//! The `/sessions` overlay — the demoted picker (spec tui-crate.md §5 (v2)): a modal list
//! over the session screen, humane rows instead of raw columns.
//!
//! Row shape: selection marker, relative time ("2h ago", from the summary's `updated_at`
//! against the injected clock's now — UI-only arithmetic, spec §5 (v2)), turn count
//! (`last_turn + 1`), the cwd's basename, and the short session id. Open sessions sort
//! newest-first; closed sessions sit dimmed at the bottom. Keys: `↑`/`↓` select, `Enter`
//! switches (unsubscribe-if-watching → resume → subscribe, via the intent chain in
//! `app.rs`), `n` creates a fresh session in the process cwd, `c` closes the selected
//! session (then refreshes the list), `d` hides the selected session (then refreshes the
//! list — tui-crate.md §12 Q5, ruled+landed gui.md §7.4: a soft delete, `session/list`
//! excludes it by default and `sessions --all` still shows it), `Esc` closes the overlay.
//! The v1 cwd/model create-prompt flow is DELETED (spec §5 (v2)).

use std::io::Write;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};
use hephaestus_events::SessionEndReason;
use hephaestus_protocol::{Request, SessionSummary};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::Paragraph;

use crate::app::{App, Effect, PendingIntent, TurnState};
use crate::render;

/// The overlay's state: the listed sessions (already sorted for display) and the
/// selection. Held as `Option<OverlayState>` inside the session screen's state — the
/// overlay IS session-screen state, not a screen of its own (spec §5 (v2)).
#[derive(Debug, Default)]
pub struct OverlayState {
    /// The rows, open sessions newest-first, closed sessions after (see [`sort_sessions`]).
    sessions: Vec<SessionSummary>,
    /// Index of the selected row (0 when the list is empty).
    selected: usize,
}

impl OverlayState {
    /// The displayed rows, in display order.
    pub fn sessions(&self) -> &[SessionSummary] {
        &self.sessions
    }

    /// The selected row's index.
    pub fn selected(&self) -> usize {
        self.selected
    }
}

/// Display order (spec §5 (v2)): open sessions newest-first by `updated_at`, closed
/// sessions after them (also newest-first), dimmed at the bottom. A stable sort so
/// same-timestamp rows keep the server's order.
fn sort_sessions(sessions: &mut [SessionSummary]) {
    sessions.sort_by(|a, b| {
        a.closed
            .cmp(&b.closed)
            .then(b.updated_at.0.cmp(&a.updated_at.0))
    });
}

/// Install a `session/list` reply into the overlay (called from `app.rs`'s
/// `Response::Sessions` arm — routing only). A reply arriving while the overlay is closed
/// is dropped: there is no list on screen, and reopening re-issues the request.
pub fn on_sessions<W: Write>(app: &mut App<W>, mut sessions: Vec<SessionSummary>) {
    if let Some(overlay) = &mut app.ui_mut().overlay {
        sort_sessions(&mut sessions);
        overlay.selected = overlay.selected.min(sessions.len().saturating_sub(1));
        overlay.sessions = sessions;
    }
}

/// The selected row's session id, if the list has rows.
fn selected_session<W: Write>(app: &App<W>) -> Option<hephaestus_events::SessionId> {
    let overlay = app.ui().overlay.as_ref()?;
    overlay.sessions.get(overlay.selected).map(|s| s.id.clone())
}

/// Handle one key while the overlay is open (spec §5 (v2)'s key set). Ctrl+C is handled
/// upstream in `session::handle_key`; everything not in the overlay's vocabulary is a
/// quiet no-op — the composer is NOT reachable under a modal.
pub fn handle_key<W: Write>(app: &mut App<W>, key: KeyEvent) -> Vec<Effect> {
    if key.kind == KeyEventKind::Release {
        return Vec::new();
    }
    match key.code {
        KeyCode::Esc => {
            app.ui_mut().overlay = None;
            Vec::new()
        }
        KeyCode::Up => {
            if let Some(overlay) = &mut app.ui_mut().overlay {
                overlay.selected = overlay.selected.saturating_sub(1);
            }
            Vec::new()
        }
        KeyCode::Down => {
            if let Some(overlay) = &mut app.ui_mut().overlay
                && overlay.selected + 1 < overlay.sessions.len()
            {
                overlay.selected += 1;
            }
            Vec::new()
        }
        KeyCode::Enter => {
            let Some(target) = selected_session(app) else {
                return Vec::new();
            };
            // Enter switches and the overlay's job is done either way — switching to the
            // current session is `switch_session`'s quiet no-op.
            app.ui_mut().overlay = None;
            app.switch_session(target)
        }
        KeyCode::Char('n') => {
            app.ui_mut().overlay = None;
            app.new_session()
        }
        KeyCode::Char('c') => {
            let Some(target) = selected_session(app) else {
                return Vec::new();
            };
            // Close the selected session, then refresh the (still-open) overlay so the
            // row moves to the dimmed closed tail (spec §5 (v2)). No `stream/unsubscribe`
            // first, deliberately: a closed session can never append again, so a leftover
            // server-side subscription is inert — and skipping it keeps this a two-step
            // chain under the one-request rule (spec §3.1).
            let effects = app.issue_request(Request::CloseSession {
                session: target,
                reason: SessionEndReason::Closed,
            });
            if !effects.is_empty() {
                app.set_pending_intent(PendingIntent::RefreshSessions);
            }
            effects
        }
        KeyCode::Char('d') => {
            let Some(target) = selected_session(app) else {
                return Vec::new();
            };
            // Hide the selected session, then refresh the (still-open) overlay — the exact
            // `c` close precedent above, mirrored key for key: no confirm modal (`c` is
            // equally one-way and modal-free), the row simply drops out of the default
            // listing on the refreshed reply. Unlike `c`, this never ends the session —
            // `session/delete` is a soft delete (gui.md §7.4's event-sourcing ruling: the
            // log is the truth, and truth does not get deleted; `session/list` merely
            // excludes hidden sessions by default, recoverable via the REPL's
            // `sessions --all`) — so hiding the CURRENTLY ACTIVE row is not special-cased
            // here either: `Response::SessionDeleted` below touches no current-session
            // state, active row or not, because there is nothing for it to reconcile.
            let effects = app.issue_request(Request::DeleteSession { session: target });
            if !effects.is_empty() {
                app.set_pending_intent(PendingIntent::RefreshSessions);
            }
            effects
        }
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------------------------------
// Row formatting (spec §5 (v2): humane labels)
// ---------------------------------------------------------------------------------------

/// Milliseconds per minute/hour/day — plain calendar arithmetic for the relative-time
/// labels (spec §5 (v2): UI-only arithmetic over `Timestamp` ms vs the injected clock).
const MINUTE_MS: u64 = 60 * 1000;
/// See [`MINUTE_MS`].
const HOUR_MS: u64 = 60 * MINUTE_MS;
/// See [`MINUTE_MS`].
const DAY_MS: u64 = 24 * HOUR_MS;

/// `then` relative to `now`, humanely: "just now" under a minute, then "Nm ago",
/// "Nh ago", "Nd ago" (spec §5 (v2)). A `then` in the future (clock skew between the
/// store's clock and ours) reads "just now" rather than inventing negative time.
pub fn relative_time(now_ms: u64, then_ms: u64) -> String {
    let elapsed = now_ms.saturating_sub(then_ms);
    if elapsed < MINUTE_MS {
        "just now".to_string()
    } else if elapsed < HOUR_MS {
        format!("{}m ago", elapsed / MINUTE_MS)
    } else if elapsed < DAY_MS {
        format!("{}h ago", elapsed / HOUR_MS)
    } else {
        format!("{}d ago", elapsed / DAY_MS)
    }
}

/// The cwd's basename — the humane stand-in for a full path in a narrow row
/// (spec §5 (v2)); a cwd of `/` (no basename) shows as itself.
fn cwd_basename(cwd: &str) -> &str {
    cwd.trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(cwd)
}

/// One overlay row's text: relative time, turn count, cwd basename, short id, and the
/// closed marker (spec §5 (v2)).
fn row_text(summary: &SessionSummary, now_ms: u64) -> String {
    // `last_turn` is the highest COMPLETED ordinal; +1 turns it into a count — the same
    // derivation as `cli::session::next_turn_from`.
    let turns = summary.last_turn.map(|t| t.0 + 1).unwrap_or(0);
    let short: String = summary
        .id
        .as_str()
        .chars()
        .take(render::SHORT_ID_CHARS)
        .collect();
    let closed = if summary.closed { "  (closed)" } else { "" };
    format!(
        "{:<10} {:>3} {}  {:<18} {short}{closed}",
        relative_time(now_ms, summary.updated_at.0),
        turns,
        if turns == 1 { "turn " } else { "turns" },
        cwd_basename(&summary.cwd),
    )
}

/// Draw the overlay into `area` (the transcript area — the composer and status bar stay
/// visible beneath the modal, spec §5 (v2)).
pub fn draw<W: Write>(frame: &mut Frame<'_>, app: &App<W>, area: Rect) {
    let dim = crate::theme::dim();
    // The modal chrome matches the composer (spec §5 (v2)): a rounded dim border with the
    // modal's name as its title, the selection marker in steel — structure, the selection
    // cursor is an idle affordance, not something happening (the heat/steel rule,
    // `crate::theme`'s top doc comment). Titled "the ledger" (copy pass, product-pass
    // "Layout": "sessions as ledger rows") — the same modal the `/sessions` command opens.
    let modal = ratatui::widgets::Block::bordered()
        .border_type(ratatui::widgets::BorderType::Rounded)
        .border_style(dim)
        .title(Span::styled(
            " the ledger ",
            Style::new().add_modifier(Modifier::BOLD),
        ));
    let inner = modal.inner(area);
    frame.render_widget(modal, area);
    let mut lines: Vec<Line<'static>> = Vec::new();
    let now_ms = app.now_ms();
    if let Some(overlay) = &app.ui().overlay {
        if overlay.sessions.is_empty() {
            // Say what would fill it (product-pass §Copy: "empty bench panels say what
            // would fill them").
            lines.push(Line::from(Span::styled(
                "  the ledger is empty — n starts one",
                dim,
            )));
        }
        for (index, summary) in overlay.sessions.iter().enumerate() {
            let selected = index == overlay.selected;
            let mut style = if selected {
                Style::new().add_modifier(Modifier::BOLD)
            } else {
                Style::new()
            };
            if summary.closed {
                // Closed sessions sit dimmed at the bottom (spec §5 (v2)).
                style = style.add_modifier(Modifier::DIM);
            }
            let marker = if selected {
                Span::styled("▸ ".to_string(), crate::theme::steel())
            } else {
                Span::raw("  ".to_string())
            };
            // THE RUNNING MARKER (concurrent-turns-plan.md Task 12, tui-crate.md §15):
            // per-session running state, shown ONLY for the row this client can actually
            // vouch for. This client holds one connection and one subscription — it never
            // learns whether a session it is not watching has a live turn (concurrent-
            // turns.md §9.3's own web-client.md §13 Q4, unresolved: a status field on
            // `SessionSummary` or N subscriptions would answer it, and this task adds
            // neither) — so a row for any OTHER session renders no live marker at all,
            // exactly `web/src/ui/Sidebar.tsx`'s Global Constraint 10 honesty rule, ported.
            // The active row's own state comes straight off [`App::turn`], itself now
            // anchored to this session's `TurnStarted`/`TurnEnded` (`App::project_event`).
            let running = app.session().is_some_and(|active| active.id == summary.id)
                && matches!(app.turn(), TurnState::Running { .. });
            let running_marker = if running {
                Span::styled(
                    format!("{} ", crate::theme::GLYPH_RUNNING),
                    crate::theme::heat(),
                )
            } else {
                Span::raw("  ".to_string())
            };
            lines.push(Line::from(vec![
                marker,
                running_marker,
                Span::styled(row_text(summary, now_ms), style),
            ]));
        }
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            "  ↑/↓ select · Enter switch · n new · c close · d hide · Esc close",
            dim,
        )));
    }
    frame.render_widget(Paragraph::new(Text::from(lines)), inner);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;
    use hephaestus_events::{Seq, SessionId, TurnId};
    use hephaestus_protocol::{Capabilities, ServerMessage};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use serde_json::json;

    use crate::app::Clock;
    use crate::app_event::AppEvent;
    use crate::client::{Client, Connected};

    /// The fixed "now" every test measures relative time against.
    const NOW_MS: u64 = 1_700_000_000_000;

    struct FixedClock;
    impl Clock for FixedClock {
        fn now_ms(&self) -> u64 {
            NOW_MS
        }
    }

    fn app() -> App<Vec<u8>> {
        App::new(
            Client::new(Vec::new()),
            Connected {
                capabilities: Capabilities::v1_without_loop(),
                protocol_version: 0,
                schema_version: 1,
                server_version: "test".to_string(),
                workspace: None,
            },
            Box::new(FixedClock),
            "/w/hephaestus".to_string(),
            Vec::new(),
        )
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

    fn summary_json(
        id: &str,
        cwd: &str,
        updated_at: u64,
        last_turn: Option<u32>,
        closed: bool,
    ) -> serde_json::Value {
        json!({
            "id": id, "cwd": cwd, "model": "none",
            "created_at": 0, "updated_at": updated_at, "next_seq": 0, "closed": closed,
            "parent": null, "forked_from": null,
            "last_turn": last_turn, "last_step": null, "hidden": false
        })
    }

    /// The typed counterpart of [`summary_json`] — for installing a session as CURRENT via
    /// `App::set_session`, which takes a `SessionSummary`, not the raw JSON the overlay's
    /// canned `session/list` replies use.
    fn summary_json_typed(
        id: &str,
        cwd: &str,
        updated_at: u64,
        last_turn: Option<u32>,
        closed: bool,
    ) -> SessionSummary {
        serde_json::from_value(summary_json(id, cwd, updated_at, last_turn, closed))
            .expect("well-formed SessionSummary fixture")
    }

    /// An app with the overlay open and three canned sessions installed (list issued via
    /// `/sessions` and answered).
    fn app_with_overlay() -> App<Vec<u8>> {
        let mut app = app();
        let mut effects = Vec::new();
        for c in "/sessions".chars() {
            effects.extend(app.update(key(KeyCode::Char(c))));
        }
        effects.extend(app.update(key(KeyCode::Enter)));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::ListSessions { .. })]
            ),
            "{effects:?}"
        );
        perform(&mut app, &effects);
        let effects = app.update(frame_event(json!({
            "jsonrpc": "2.0", "id": 1,
            "result": {"type": "sessions", "sessions": [
                // Server order scrambled on purpose: closed first, oldest in the middle.
                summary_json("01JB2CCCC", "/w/other", NOW_MS - 3 * DAY_MS, Some(7), true),
                summary_json("01JC4BBBB", "/w/scratch", NOW_MS - 30 * MINUTE_MS, None, false),
                summary_json("01JD8AAAA", "/w/hephaestus", NOW_MS - 2 * HOUR_MS, Some(2), false),
            ]}
        })));
        assert!(effects.is_empty());
        app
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

    /// The foreground color of the cell at `(x, y)` in a freshly drawn full screen — the
    /// styled counterpart of [`snapshot`] (which keeps only symbols), for deliverable 4's
    /// "the picker" render test.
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

    /// The `(x, y)` of the first cell in a freshly drawn full screen whose symbol is `glyph`.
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

    // The humane-labels snapshot (spec §5 (v2)): relative times, turn counts, cwd
    // basenames, short ids; open sessions newest-first, closed dimmed at the bottom.
    #[test]
    fn overlay_snapshot_shows_humane_rows_sorted_open_first() {
        let mut app = app_with_overlay();
        let rows = snapshot(&mut app, 70, 12);
        let all = rows.join("\n");
        assert!(all.contains("ledger"), "{all}");
        // Humane labels, not raw columns.
        assert!(all.contains("30m ago"), "{all}");
        assert!(all.contains("2h ago"), "{all}");
        assert!(all.contains("3d ago"), "{all}");
        assert!(all.contains("scratch"), "cwd basename, not the path: {all}");
        assert!(!all.contains("/w/scratch"), "{all}");
        // Turn counts: last_turn + 1, else 0.
        assert!(all.contains("0 turns"), "{all}");
        assert!(all.contains("3 turns"), "{all}");
        assert!(all.contains("8 turns"), "{all}");
        // Short ids only.
        assert!(all.contains("01JC4BBB"), "{all}");
        assert!(!all.contains("01JC4BBBB"), "short id — 8 chars: {all}");
        // Order: open newest-first, closed at the bottom.
        let scratch = rows.iter().position(|r| r.contains("scratch")).unwrap();
        let heph = rows.iter().position(|r| r.contains("hephaestus")).unwrap();
        let closed = rows.iter().position(|r| r.contains("(closed)")).unwrap();
        assert!(scratch < heph && heph < closed, "{all}");
        // The key footer and exactly one selection marker.
        assert!(all.contains("Enter switch"), "{all}");
        assert!(all.contains("c close"), "{all}");
        assert!(all.contains("d hide"), "{all}");
        assert_eq!(rows.iter().filter(|r| r.contains('▸')).count(), 1, "{all}");
        // The raw "model none" column of v1 is gone.
        assert!(!all.contains("none"), "{all}");
    }

    // Deliverable 4 ("the picker"): the theme is pinned by a styled buffer cell, not
    // eyeballed. The selection marker is steel — an idle affordance, not something
    // happening (the heat/steel rule, `crate::theme`'s top doc comment) — and the modal's
    // own title now reads "the ledger" (the copy pass, §13.4 of the amendment).
    #[test]
    fn the_selection_marker_is_steel_and_the_title_is_the_ledger() {
        let mut app = app_with_overlay();
        let all = snapshot(&mut app, 70, 12).join("\n");
        assert!(all.contains("the ledger"), "{all}");

        let (x, y) = find_cell(&mut app, 70, 12, "▸").expect("the selection marker is on screen");
        assert_eq!(
            cell_fg(&mut app, 70, 12, x, y),
            crate::theme::STEEL,
            "the selection cursor is steel"
        );
    }

    /// The running marker (concurrent-turns-plan.md Task 12, tui-crate.md §15): the ACTIVE
    /// session's own row — and ONLY that row — carries `theme::GLYPH_RUNNING` in
    /// `theme::heat()` while `App::turn()` is `Running`, tracing app.rs's new
    /// `TurnStarted`/`TurnEnded` anchoring straight through to the ledger. The other two
    /// listed sessions (never subscribed by this client) render no marker at all — the
    /// honesty rule `web/src/ui/Sidebar.tsx`'s Global Constraint 10 states for the same
    /// reason, ported.
    #[test]
    fn the_active_running_session_carries_the_heat_marker_and_no_other_row_does() {
        let mut app = app();
        // Install "01JD8AAAA" (cwd "/w/hephaestus") as the CURRENT session — the same id
        // `d_on_the_active_session_leaves_current_session_state_untouched` uses to install
        // one directly via `App::set_session`, ahead of any `/sessions` list.
        app.set_session(summary_json_typed(
            "01JD8AAAA",
            "/w/hephaestus",
            NOW_MS - 2 * HOUR_MS,
            Some(2),
            false,
        ));
        assert_eq!(app.turn(), TurnState::Idle, "no turn yet");

        // A live `TurnStarted` for that SAME session — the one signal `App::project_event`
        // now anchors `TurnState` to (app.rs's `TurnSubmitted` arm no longer does).
        let effects = app.update(frame_event(json!({
            "jsonrpc": "2.0",
            "method": "stream/event",
            "params": {
                "session": "01JD8AAAA",
                "event": {
                    "seq": 10,
                    "session": "01JD8AAAA",
                    "at": 0,
                    "body": {"journal": {
                        "type": "turn_started", "turn": 3, "trigger": "user_input"
                    }}
                }
            }
        })));
        assert!(effects.is_empty());
        assert!(
            matches!(
                app.turn(),
                TurnState::Running {
                    turn: TurnId(3),
                    ..
                }
            ),
            "TurnStarted opened the running state: {:?}",
            app.turn()
        );

        // Open `/sessions` — the canned list carries the SAME three rows every other overlay
        // test uses, "01JD8AAAA" (the now-running active session) among them.
        let mut effects = Vec::new();
        for c in "/sessions".chars() {
            effects.extend(app.update(key(KeyCode::Char(c))));
        }
        effects.extend(app.update(key(KeyCode::Enter)));
        perform(&mut app, &effects);
        let effects = app.update(frame_event(json!({
            "jsonrpc": "2.0", "id": 1,
            "result": {"type": "sessions", "sessions": [
                summary_json("01JB2CCCC", "/w/other", NOW_MS - 3 * DAY_MS, Some(7), true),
                summary_json("01JC4BBBB", "/w/scratch", NOW_MS - 30 * MINUTE_MS, None, false),
                summary_json("01JD8AAAA", "/w/hephaestus", NOW_MS - 2 * HOUR_MS, Some(2), false),
            ]}
        })));
        assert!(effects.is_empty());

        let rows = snapshot(&mut app, 70, 12);
        let active_row = rows
            .iter()
            .find(|r| r.contains("hephaestus"))
            .expect("the active session's row is on screen");
        assert!(
            active_row.contains(crate::theme::GLYPH_RUNNING),
            "the active row carries the running marker: {active_row}"
        );
        for other in ["scratch", "(closed)"] {
            let row = rows
                .iter()
                .find(|r| r.contains(other))
                .unwrap_or_else(|| panic!("row for {other} is on screen: {rows:?}"));
            assert!(
                !row.contains(crate::theme::GLYPH_RUNNING),
                "a session this client never subscribed to renders no live marker \
                 (Global Constraint 10, ported): {row}"
            );
        }

        // The marker's own color is heat — happening now, the same token every OTHER
        // "running" glyph in this restyle carries (tui-crate.md §13.2's table).
        let (x, y) = find_cell(&mut app, 70, 12, crate::theme::GLYPH_RUNNING)
            .expect("the running marker is on screen");
        assert_eq!(
            cell_fg(&mut app, 70, 12, x, y),
            crate::theme::HEAT,
            "the running marker is heat, not an ad-hoc color"
        );
    }

    // The modal's own border is dim structure, not a bare rule color (`theme::dim()` =
    // `TEXT_MUTED` + the DIM modifier), and a closed session's row carries the DIM modifier
    // too (spec §5 (v2): closed sessions sit dimmed at the bottom) — pinned by styled cells,
    // same TestBackend pattern as the marker/title test above.
    #[test]
    fn the_border_is_dim_and_a_closed_row_carries_the_dim_modifier() {
        let mut app = app_with_overlay();
        let rows = snapshot(&mut app, 70, 12);
        let all = rows.join("\n");
        // The rule glyphs (spec §5 (v2): "the modal chrome matches the composer" — a rounded
        // border) actually render.
        assert!(all.contains('╭') && all.contains('─'), "{all}");
        let (cy, cx) = rows
            .iter()
            .enumerate()
            .find_map(|(y, r)| r.find("(closed)").map(|x| (y as u16, x as u16)))
            .expect("the closed row's \"(closed)\" tag is on screen");

        let backend = TestBackend::new(70, 12);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| crate::screens::draw(frame, &mut app))
            .expect("draw");
        let buffer = terminal.backend().buffer();

        let (bx, by) = (0..buffer.area.height)
            .flat_map(|y| (0..buffer.area.width).map(move |x| (x, y)))
            .find(|&(x, y)| buffer.cell((x, y)).expect("cell inside area").symbol() == "╭")
            .expect("the modal's rounded top-left corner is on screen");
        let corner = buffer.cell((bx, by)).expect("cell inside area");
        assert_eq!(
            corner.fg,
            crate::theme::TEXT_MUTED,
            "the border reads TEXT_MUTED, not a bare rule color"
        );
        assert!(
            corner.modifier.contains(Modifier::DIM),
            "the border carries the dim modifier"
        );

        let tag = buffer.cell((cx, cy)).expect("cell inside area");
        assert!(
            tag.modifier.contains(Modifier::DIM),
            "the closed session's row is dimmed"
        );
    }

    // Enter switches to the selected session: resume (not watching) then subscribe, and
    // the overlay closes (spec §5 (v2)).
    #[test]
    fn enter_switches_to_the_selected_session_and_closes_the_overlay() {
        let mut app = app_with_overlay();
        let effects = app.update(key(KeyCode::Enter));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::ResumeSession { session })]
                    if session == &SessionId::new("01JC4BBBB")
            ),
            "the top (newest open) row is selected by default: {effects:?}"
        );
        assert!(app.ui().overlay.is_none(), "the overlay closed");
        perform(&mut app, &effects);
        let effects = app.update(frame_event(json!({
            "jsonrpc": "2.0", "id": 2,
            "result": {"type": "session_resumed",
                       "summary": summary_json("01JC4BBBB", "/w/scratch", NOW_MS, None, false),
                       "repaired": []}
        })));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::Subscribe { session, from_seq: Seq(0) })]
                    if session == &SessionId::new("01JC4BBBB")
            ),
            "the resume reply chains the subscribe: {effects:?}"
        );
    }

    // ↑/↓ move and clamp; Esc closes without sending anything.
    #[test]
    fn selection_moves_clamps_and_esc_closes() {
        let mut app = app_with_overlay();
        assert!(app.update(key(KeyCode::Up)).is_empty());
        for _ in 0..5 {
            assert!(app.update(key(KeyCode::Down)).is_empty());
        }
        let overlay = app.ui().overlay.as_ref().expect("open");
        assert_eq!(overlay.selected(), 2, "clamped to the last row");
        assert!(app.update(key(KeyCode::Esc)).is_empty());
        assert!(app.ui().overlay.is_none(), "Esc closed the overlay");
    }

    // n creates a fresh session in the process cwd — no prompts (spec §5 (v2)).
    #[test]
    fn n_creates_in_the_process_cwd_without_prompts() {
        let mut app = app_with_overlay();
        let effects = app.update(key(KeyCode::Char('n')));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::CreateSession { cwd, model, parent: None, forked_from: None })]
                    if cwd == "/w/hephaestus" && model == "none"
            ),
            "{effects:?}"
        );
        assert!(app.ui().overlay.is_none(), "the overlay closed");
    }

    // c closes the SELECTED session and then refreshes the list; the overlay stays open.
    #[test]
    fn c_closes_the_selected_session_then_refreshes_the_list() {
        let mut app = app_with_overlay();
        let effects = app.update(key(KeyCode::Char('c')));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::CloseSession { session, reason: SessionEndReason::Closed })]
                    if session == &SessionId::new("01JC4BBBB")
            ),
            "{effects:?}"
        );
        assert!(app.ui().overlay.is_some(), "the overlay stays open");
        perform(&mut app, &effects);
        let effects = app.update(frame_event(json!({
            "jsonrpc": "2.0", "id": 2,
            "result": {"type": "session_closed", "session": "01JC4BBBB"}
        })));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::ListSessions { .. })]
            ),
            "the close reply triggers the list refresh: {effects:?}"
        );
    }

    // d hides the SELECTED session and then refreshes the list; the overlay stays open —
    // the exact `c` close shape (tui-crate.md §12 Q5, ruled+landed gui.md §7.4).
    #[test]
    fn d_hides_the_selected_session_then_refreshes_the_list() {
        let mut app = app_with_overlay();
        let effects = app.update(key(KeyCode::Char('d')));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::DeleteSession { session })]
                    if session == &SessionId::new("01JC4BBBB")
            ),
            "{effects:?}"
        );
        assert!(app.ui().overlay.is_some(), "the overlay stays open");
        perform(&mut app, &effects);
        let effects = app.update(frame_event(json!({
            "jsonrpc": "2.0", "id": 2,
            "result": {"type": "session_deleted", "session": "01JC4BBBB", "seq": 99}
        })));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::ListSessions { .. })]
            ),
            "the delete reply triggers the list refresh: {effects:?}"
        );
    }

    // Hiding the CURRENTLY ACTIVE session is not special-cased: unlike `session/close`,
    // `session/delete` is purely a listing property (gui.md §7.4; protocol's own doc on
    // `DeleteSession`: "does not touch state's current session or subscription — hiding
    // does not unsubscribe and does not close"). The active session, its turn state, and
    // its subscription flag are all untouched before and after the reply lands.
    #[test]
    fn d_on_the_active_session_leaves_current_session_state_untouched() {
        let mut app = app();
        app.set_session(summary_json_typed(
            "01JD8AAAA",
            "/w/hephaestus",
            NOW_MS - 2 * HOUR_MS,
            Some(2),
            false,
        ));
        let mut effects = Vec::new();
        for c in "/sessions".chars() {
            effects.extend(app.update(key(KeyCode::Char(c))));
        }
        effects.extend(app.update(key(KeyCode::Enter)));
        perform(&mut app, &effects);
        let effects = app.update(frame_event(json!({
            "jsonrpc": "2.0", "id": 1,
            "result": {"type": "sessions", "sessions": [
                summary_json("01JB2CCCC", "/w/other", NOW_MS - 3 * DAY_MS, Some(7), true),
                summary_json("01JC4BBBB", "/w/scratch", NOW_MS - 30 * MINUTE_MS, None, false),
                summary_json("01JD8AAAA", "/w/hephaestus", NOW_MS - 2 * HOUR_MS, Some(2), false),
            ]}
        })));
        assert!(effects.is_empty());
        // Display order: scratch (30m) newest, hephaestus (2h) next, closed row last — so
        // the active row ("01JD8AAAA") is index 1.
        assert!(app.update(key(KeyCode::Down)).is_empty());
        let subscribed_before = app.ui().subscribed;
        let effects = app.update(key(KeyCode::Char('d')));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::DeleteSession { session })]
                    if session == &SessionId::new("01JD8AAAA")
            ),
            "hiding the active row sends the same request as any other row: {effects:?}"
        );
        assert_eq!(
            app.session().map(|s| s.id.clone()),
            Some(SessionId::new("01JD8AAAA")),
            "the request alone must not touch the active session"
        );
        perform(&mut app, &effects);
        let effects = app.update(frame_event(json!({
            "jsonrpc": "2.0", "id": 2,
            "result": {"type": "session_deleted", "session": "01JD8AAAA", "seq": 42}
        })));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::ListSessions { .. })]
            ),
            "the reply still only refreshes the list: {effects:?}"
        );
        assert_eq!(
            app.session().map(|s| s.id.clone()),
            Some(SessionId::new("01JD8AAAA")),
            "session/delete never reconciles current-session state, active row or not \
             (contrast Response::SessionClosed, which clears it)"
        );
        assert_eq!(
            app.ui().subscribed,
            subscribed_before,
            "the subscription flag is untouched too"
        );
    }

    // An empty overlay: every session key is a quiet no-op, never a panic.
    #[test]
    fn empty_overlay_keys_are_quiet_no_ops() {
        let mut app = app();
        app.ui_mut().overlay = Some(OverlayState::default());
        assert!(app.update(key(KeyCode::Enter)).is_empty());
        assert!(app.update(key(KeyCode::Char('c'))).is_empty());
        assert!(app.update(key(KeyCode::Char('d'))).is_empty());
        assert!(app.update(key(KeyCode::Up)).is_empty());
        assert!(app.update(key(KeyCode::Down)).is_empty());
        // The modal owns the keyboard: typed characters do NOT reach the composer.
        assert!(app.update(key(KeyCode::Char('x'))).is_empty());
        assert_eq!(app.ui().editor.text(), "");
    }

    // The relative-time table (spec §5 (v2)), including the future-skew clamp.
    #[test]
    fn relative_time_table() {
        assert_eq!(relative_time(NOW_MS, NOW_MS - 30_000), "just now");
        assert_eq!(relative_time(NOW_MS, NOW_MS - 5 * MINUTE_MS), "5m ago");
        assert_eq!(relative_time(NOW_MS, NOW_MS - 2 * HOUR_MS), "2h ago");
        assert_eq!(relative_time(NOW_MS, NOW_MS - 3 * DAY_MS), "3d ago");
        assert_eq!(relative_time(NOW_MS, NOW_MS + HOUR_MS), "just now");
    }

    // The cwd-basename helper: last component, tolerant of trailing slashes and `/`.
    #[test]
    fn cwd_basename_table() {
        assert_eq!(cwd_basename("/w/hephaestus"), "hephaestus");
        assert_eq!(cwd_basename("/w/hephaestus/"), "hephaestus");
        assert_eq!(cwd_basename("/"), "/");
        assert_eq!(cwd_basename("relative"), "relative");
    }
}
