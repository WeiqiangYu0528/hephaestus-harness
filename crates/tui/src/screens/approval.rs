//! The approval modal — the affordance tui-crate.md §10 deferred to the server split, and
//! the whole point of server-crate.md §6.4.5a.
//!
//! The server's `ChannelApprover` mints an [`ApprovalId`], emits
//! `Notification::ApprovalRequest`, and then **blocks the turn** on the client's
//! `approval/respond` (server spec §6.4.5a; the worked `bash date` sequence is §6.4.6).
//! Nothing else in this crate is answered while the answer is owed, so the modal owns the
//! keyboard the moment it opens, and its answer goes out on the CONTROL path
//! ([`crate::client::Client::send_control`]) — the single in-flight slot is occupied by the
//! very `turn/submit` that is blocked on this approval, so an answer that waited for the
//! slot would wait forever.
//!
//! Keys: `a` allow once, `A` allow always, `d` / `Esc` deny. There is no "no answer": the
//! server fails closed after 30 minutes (`APPROVAL_TIMEOUT`, server spec §6.4.5a), and
//! quitting drops the write half, which the server reads as `Disconnected` → `Cancelled`.

use std::io::Write;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};
use hephaestus_events::{ApprovalDecision, SessionId};
use hephaestus_protocol::{ApprovalId, ApprovalPrompt, Request};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::Paragraph;

use crate::app::{App, Effect};

/// One approval awaiting a human answer — the notification's three fields, kept whole.
///
/// Held in a `Vec` on [`crate::screens::session::SessionState`]: the front entry is the one
/// on screen, the rest are QUEUED. The server can only block on one approval at a time
/// today (server spec §6.4.5a: "at most one entry deep because approvals are serialized by
/// construction"), but this client does not assume that — a second request while one is open
/// queues rather than overwriting, because overwriting would strand a prompt the server is
/// still blocked on.
#[derive(Clone, PartialEq, Debug)]
pub struct PendingApproval {
    /// The approval id to answer with (`approval/respond` correlates on it).
    pub approval: ApprovalId,
    /// The session the call belongs to — carried for the record; this client watches one
    /// session at a time (see `App::on_notification`'s note on the unchecked `session`).
    pub session: SessionId,
    /// What is being asked, and why (`summary` + `policy`, both opaque strings).
    pub prompt: ApprovalPrompt,
}

/// Handle one key while the modal is open. Ctrl+C is handled upstream in
/// `session::handle_key`; everything outside the four-key vocabulary is a quiet no-op — the
/// composer is NOT reachable under a modal (the same rule as the `/sessions` overlay and the
/// `/model` picker).
pub fn handle_key<W: Write>(app: &mut App<W>, key: KeyEvent) -> Vec<Effect> {
    if key.kind == KeyEventKind::Release {
        return Vec::new();
    }
    match key.code {
        KeyCode::Char('a') => answer(app, ApprovalDecision::AllowOnce),
        KeyCode::Char('A') => answer(app, ApprovalDecision::AllowAlways),
        KeyCode::Char('d') | KeyCode::Esc => answer(app, ApprovalDecision::Deny),
        _ => Vec::new(),
    }
}

/// Answer the front prompt with `decision` and open the next queued one, if any.
///
/// The entry leaves the queue HERE, not on `ApprovalRecorded`: the answer is already on the
/// wire, so leaving the modal up would invite a second answer to an approval the server has
/// already consumed. `App::record_approval_answer` remembers the decision so the
/// `ApprovalRecorded` reply can name it in the chat notice.
fn answer<W: Write>(app: &mut App<W>, decision: ApprovalDecision) -> Vec<Effect> {
    if app.ui().approvals.is_empty() {
        return Vec::new();
    }
    let pending = app.ui_mut().approvals.remove(0);
    app.record_approval_answer(pending.approval, decision);
    // The CONTROL path, not `issue_request`: `turn/submit` is in the slot and the server is
    // blocked inside the gate waiting for exactly this frame (server spec §6.4.4–§6.4.5a).
    vec![Effect::SendControl(Request::ApprovalResponse {
        approval: pending.approval,
        decision,
    })]
}

/// The human label for a decision — used by the modal's key legend and by the
/// `ApprovalRecorded` notice, so the two can never drift apart.
pub fn decision_label(decision: ApprovalDecision) -> &'static str {
    match decision {
        ApprovalDecision::AllowOnce => "allowed once",
        ApprovalDecision::AllowAlways => "allowed always",
        ApprovalDecision::Deny => "denied",
        ApprovalDecision::Cancelled => "cancelled",
        ApprovalDecision::TimedOut => "timed out",
    }
}

/// Draw the modal into `area` (the transcript area — composer and status bar stay visible
/// beneath it, exactly like the `/sessions` overlay and the `/model` picker).
///
/// The two facts a human needs to decide are the two the prompt carries, and both are
/// PROMINENT: the call summary (what would run) and the policy that asked (why the question
/// exists). Neither is abbreviated — a truncated `bash` line is how a human approves the
/// wrong command.
pub fn draw<W: Write>(frame: &mut Frame<'_>, app: &App<W>, area: Rect) {
    let dim = Style::new().add_modifier(Modifier::DIM);
    let bold = Style::new().add_modifier(Modifier::BOLD);
    let Some(pending) = app.ui().approvals.first() else {
        return;
    };
    let queued = app.ui().approvals.len().saturating_sub(1);
    let title = if queued == 0 {
        " approval required ".to_string()
    } else {
        format!(" approval required  (+{queued} queued) ")
    };
    let modal = ratatui::widgets::Block::bordered()
        .border_type(ratatui::widgets::BorderType::Rounded)
        // The accent, not dim: this modal is the one that blocks a running turn.
        .border_style(Style::new().fg(crate::render::ACCENT))
        .title(Span::styled(title, bold));
    let inner = modal.inner(area);
    frame.render_widget(modal, area);

    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(Span::styled(
        format!("  tool call {}", pending.prompt.call.as_str()),
        dim,
    )));
    lines.push(Line::default());
    for line in pending.prompt.summary.lines() {
        lines.push(Line::from(Span::styled(format!("  {line}"), bold)));
    }
    lines.push(Line::default());
    lines.push(Line::from(vec![
        Span::styled("  policy  ".to_string(), dim),
        Span::styled(
            pending.prompt.policy.clone(),
            Style::new().fg(crate::render::ACCENT),
        ),
    ]));
    lines.push(Line::default());
    lines.push(Line::from(Span::styled(
        "  a allow once · A allow always · d/Esc deny".to_string(),
        dim,
    )));
    frame.render_widget(Paragraph::new(Text::from(lines)), inner);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;
    use hephaestus_events::{Seq, SessionId, SyntheticReason, Timestamp, ToolCallId};
    use hephaestus_protocol::Capability;
    use hephaestus_protocol::{Capabilities, SessionSummary};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use serde_json::json;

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
        }
    }

    /// An app against a server that SERVES approvals (`v1_with_controls` — the split every
    /// production server advertises, server-crate.md §6.4.6), with a `turn/submit` already
    /// on the wire: the state every approval prompt actually arrives in.
    fn app_mid_turn() -> App<Vec<u8>> {
        let mut app = App::new(
            Client::new(Vec::new()),
            Connected {
                capabilities: Capabilities::v1_with_controls(),
                protocol_version: 1,
                schema_version: 1,
                server_version: "test".to_string(),
            },
            Box::new(FixedClock),
            "/w".to_string(),
            Vec::new(),
        );
        app.set_session(summary());
        let effects = app.submit_line("run date".to_string());
        for effect in &effects {
            if let Effect::Send(request) = effect {
                app.client_mut()
                    .send(request.clone())
                    .expect("the slot is empty");
            }
        }
        assert!(matches!(app.turn(), TurnState::Running { .. }));
        app
    }

    /// The `approval/request` notification of server-crate.md §6.4.6's worked `bash date`
    /// sequence, byte for byte in shape.
    fn approval_request(id: u64, call: &str, summary: &str) -> AppEvent {
        AppEvent::Frame(
            serde_json::from_value(json!({
                "jsonrpc": "2.0",
                "method": "approval/request",
                "params": {
                    "approval": id,
                    "session": "s1",
                    "request": {"call": call, "summary": summary, "policy": "tool-policy"}
                }
            }))
            .expect("canned approval/request decodes"),
        )
    }

    fn key(code: KeyCode) -> AppEvent {
        AppEvent::Key(KeyEvent::new(code, KeyModifiers::NONE))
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
                Effect::Quit => {}
            }
        }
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

    // The modal opens on the notification and shows the two facts a human decides with —
    // the summary and the policy — plus the key legend.
    #[test]
    /// THE §4 GATE ON THE INBOUND PATH (found in review, 2026-08-22; tui-crate.md §4).
    /// A server that never advertised `Approvals` has no business driving a modal over
    /// this transcript: a skewed, buggy, or hostile peer could otherwise pop a prompt and
    /// harvest the keystroke that answers it. The prompt must be REFUSED loudly (a banner,
    /// never a silent drop), no modal may open, and no key may then produce an
    /// `approval/respond` on either path.
    #[test]
    fn an_unadvertised_approval_request_is_refused_and_never_prompts() {
        let mut app = App::new(
            Client::new(Vec::new()),
            Connected {
                // The pre-split advertisement: Approvals is `not_yet_served`.
                capabilities: Capabilities::v1_without_loop(),
                protocol_version: 1,
                schema_version: 1,
                server_version: "test".to_string(),
            },
            Box::new(FixedClock),
            "/w".to_string(),
            Vec::new(),
        );
        app.set_session(summary());
        assert!(!app.capabilities().serves(Capability::Approvals));

        assert!(
            app.update(approval_request(0, "toolu_9", "run `date`"))
                .is_empty()
        );
        assert!(
            app.ui().approvals.is_empty(),
            "an unadvertised prompt must never queue"
        );

        // It was refused LOUDLY, naming the capability.
        let said = format!("{:?}", app.chat().items());
        assert!(said.contains("without advertising"), "{said}");
        assert!(said.contains("Approvals"), "{said}");

        // And no key can now answer an approval that was never accepted.
        for code in [
            KeyCode::Char('a'),
            KeyCode::Char('A'),
            KeyCode::Char('d'),
            KeyCode::Esc,
        ] {
            let effects = app.update(key(code));
            assert!(
                !effects.iter().any(|e| matches!(
                    e,
                    Effect::Send(Request::ApprovalResponse { .. })
                        | Effect::SendControl(Request::ApprovalResponse { .. })
                )),
                "{code:?} answered an approval that was refused"
            );
        }
    }

    #[test]
    fn approval_request_opens_the_modal_showing_summary_policy_and_keys() {
        let mut app = app_mid_turn();
        assert!(
            app.update(approval_request(0, "toolu_9", "run `date`"))
                .is_empty()
        );
        assert_eq!(app.ui().approvals.len(), 1);

        let lines = snapshot(&mut app, 62, 14);
        let screen = lines.join("\n");
        assert!(screen.contains("approval required"), "{screen}");
        assert!(screen.contains("toolu_9"), "{screen}");
        assert!(screen.contains("run `date`"), "{screen}");
        assert!(screen.contains("policy"), "{screen}");
        assert!(screen.contains("tool-policy"), "{screen}");
        assert!(screen.contains("a allow once"), "{screen}");
        assert!(screen.contains("A allow always"), "{screen}");
        assert!(screen.contains("d/Esc deny"), "{screen}");
        // The composer and the status bar stay visible beneath the modal.
        assert!(screen.contains("turn 0"), "{screen}");
    }

    // EACH key sends its decision on the CONTROL path, WHILE `turn/submit` occupies the
    // slot — the entire point of server-crate.md §6.4.5a. The main slot must be untouched
    // and the frame must actually be on the wire.
    #[test]
    fn every_key_answers_on_the_control_path_without_touching_the_slot() {
        for (code, expected, tag) in [
            (
                KeyCode::Char('a'),
                ApprovalDecision::AllowOnce,
                "allow_once",
            ),
            (
                KeyCode::Char('A'),
                ApprovalDecision::AllowAlways,
                "allow_always",
            ),
            (KeyCode::Char('d'), ApprovalDecision::Deny, "deny"),
            (KeyCode::Esc, ApprovalDecision::Deny, "deny"),
        ] {
            let mut app = app_mid_turn();
            app.update(approval_request(0, "toolu_9", "run `date`"));
            let effects = app.update(key(code));
            assert_eq!(
                effects,
                vec![Effect::SendControl(Request::ApprovalResponse {
                    approval: ApprovalId(0),
                    decision: expected,
                })],
                "key {code:?}"
            );
            assert!(
                app.ui().approvals.is_empty(),
                "the answered prompt leaves the queue at keypress"
            );
            assert_eq!(
                app.client().in_flight().map(|p| p.method),
                Some("turn/submit"),
                "the single in-flight slot is untouched by the answer"
            );
            perform(&mut app, &effects);
            let wire = String::from_utf8(app.client().writer().clone()).expect("utf-8 wire");
            assert!(
                wire.contains(r#""method":"approval/respond""#) && wire.contains(tag),
                "the frame must be on the wire: {wire}"
            );
            assert_eq!(app.client().control_in_flight(), 1);
        }
    }

    // `ApprovalRecorded` closes the prompt (already closed at keypress) and names the
    // decision in the chat — the reply itself carries only the id.
    #[test]
    fn approval_recorded_closes_the_modal_and_names_the_decision() {
        let mut app = app_mid_turn();
        app.update(approval_request(0, "toolu_9", "run `date`"));
        let effects = app.update(key(KeyCode::Char('a')));
        perform(&mut app, &effects);
        app.update(AppEvent::Frame(
            serde_json::from_value(json!({
                "jsonrpc": "2.0", "id": 2,
                "result": {"type": "approval_recorded", "approval": 0}
            }))
            .expect("canned approval_recorded"),
        ));
        assert!(app.ui().approvals.is_empty());
        assert_eq!(app.client().control_in_flight(), 0);
        assert!(
            matches!(
                app.chat().last(),
                Some(ChatItem::Notice(t)) if t.contains("approval 0") && t.contains("allowed once")
            ),
            "{:?}",
            app.chat().last()
        );
        // The turn is still running: the answer did not end it.
        assert!(matches!(app.turn(), TurnState::Running { .. }));
    }

    // A SECOND request while one is open QUEUES and opens after the first is answered —
    // the server serializes approvals today (§6.4.5a), but this client does not assume it.
    #[test]
    fn a_second_request_queues_and_opens_after_the_first_is_answered() {
        let mut app = app_mid_turn();
        app.update(approval_request(0, "toolu_9", "run `date`"));
        app.update(approval_request(1, "toolu_10", "write `/etc/hosts`"));
        assert_eq!(app.ui().approvals.len(), 2);

        let screen = snapshot(&mut app, 62, 14).join("\n");
        assert!(
            screen.contains("run `date`"),
            "the FIRST is on screen: {screen}"
        );
        assert!(screen.contains("+1 queued"), "{screen}");

        let effects = app.update(key(KeyCode::Char('a')));
        perform(&mut app, &effects);
        assert_eq!(app.ui().approvals.len(), 1);
        assert_eq!(app.ui().approvals[0].approval, ApprovalId(1));

        let lines = snapshot(&mut app, 62, 14);
        let screen = lines.join("\n");
        assert!(screen.contains("write `/etc/hosts`"), "{screen}");
        assert!(
            !lines[0].contains("queued"),
            "the last prompt names no queue in its title: {}",
            lines[0]
        );

        // And its answer carries the SECOND id, on the control path, both outstanding.
        let effects = app.update(key(KeyCode::Char('d')));
        assert_eq!(
            effects,
            vec![Effect::SendControl(Request::ApprovalResponse {
                approval: ApprovalId(1),
                decision: ApprovalDecision::Deny,
            })]
        );
        perform(&mut app, &effects);
        assert_eq!(app.client().control_in_flight(), 2);
    }

    // While the modal is open it OWNS the keyboard: nothing reaches the composer, and no
    // key outside the four-key vocabulary does anything at all.
    #[test]
    fn the_modal_owns_the_keyboard_while_it_is_open() {
        let mut app = app_mid_turn();
        app.update(approval_request(0, "toolu_9", "run `date`"));
        for code in [
            KeyCode::Char('x'),
            KeyCode::Char('/'),
            KeyCode::Enter,
            KeyCode::Up,
            KeyCode::PageUp,
        ] {
            assert!(app.update(key(code)).is_empty(), "{code:?} must do nothing");
        }
        assert_eq!(app.ui().editor.text(), "", "no key reached the composer");
        assert_eq!(app.ui().approvals.len(), 1, "the prompt is still up");
    }

    // A tool call denied through the modal resolves through the EXISTING ToolResult path:
    // the synthetic ⊘ card, rendered with its reason — no new rendering machinery.
    #[test]
    fn a_denied_call_resolves_through_the_existing_tool_result_path() {
        let mut app = app_mid_turn();
        app.update(approval_request(0, "toolu_9", "run `date`"));
        let effects = app.update(key(KeyCode::Char('d')));
        perform(&mut app, &effects);
        // The assistant declared the call (the card exists), then its denied result lands.
        app.update(AppEvent::Frame(
            serde_json::from_value(json!({
                "jsonrpc": "2.0", "method": "stream/event",
                "params": {"session": "s1", "event": {
                    "seq": 5, "session": "s1", "at": 0,
                    "body": {"surface": {"type": "assistant_message",
                        "step": {"turn": 0, "step": 0}, "content": [],
                        "calls": [{"id": "toolu_9", "slot": 0, "name": "bash",
                                   "args": {"command": "date"}}],
                        "stop_reason": "tool_use", "source_deltas": []}}}}
            }))
            .expect("canned assistant_message"),
        ));
        app.update(AppEvent::Frame(
            serde_json::from_value(json!({
                "jsonrpc": "2.0", "method": "stream/event",
                "params": {"session": "s1", "event": {
                    "seq": 6, "session": "s1", "at": 0,
                    "body": {"surface": {"type": "tool_result", "call": "toolu_9",
                        "step": {"turn": 0, "step": 0}, "slot": 0,
                        "outcome": {"status": "synthetic", "reason": "denied",
                                    "message": "denied by the human"}}}}}
            }))
            .expect("canned tool_result"),
        ));
        let card = app
            .chat()
            .items()
            .iter()
            .find_map(|item| match item {
                ChatItem::Tool(card) if card.call == ToolCallId::new("toolu_9") => Some(card),
                _ => None,
            })
            .expect("the tool card exists");
        assert!(
            matches!(
                &card.state,
                crate::chat::ToolCardState::Skipped { reason, message }
                    if *reason == SyntheticReason::Denied && message == "denied by the human"
            ),
            "the ⊘ synthetic card renders the reason, through the EXISTING path: {:?}",
            card.state
        );
    }
}
