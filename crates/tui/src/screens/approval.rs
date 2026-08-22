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
