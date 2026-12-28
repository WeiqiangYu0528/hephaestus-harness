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
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::Paragraph;

use crate::app::{App, Effect};
use crate::theme;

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
    /// What is being asked (`name` + `args` — the call itself), and why (`summary` +
    /// `policy`). Kept WHOLE: the modal renders the arguments verbatim, which is the entire
    /// point of the 2026-08-22 amendment to server-crate.md §6.4.5a.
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
/// **The WHAT comes first and is never abbreviated** (server-crate.md §6.4.5a, amended
/// 2026-08-22; tui-crate.md §5.5 and §10). Until that amendment the wire prompt carried no
/// `name`/`args` at all, so this modal could only show a tool-call id and the policy's reason
/// — a user staring at `tool call call_yo7r2z80` had no way to know a `curl` was about to run.
/// The tool name and its arguments are now the loudest thing on screen, wrapped rather than
/// truncated: a clipped `bash` line is how a human approves the wrong command.
///
/// The policy summary stays, DIM, underneath — it is the WHY, and it is secondary to the WHAT.
pub fn draw<W: Write>(frame: &mut Frame<'_>, app: &App<W>, area: Rect) {
    let dim = theme::dim();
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
    // Content is built BEFORE the box, because the box is sized to it: the modal hugs the
    // prompt rather than stretching over the whole transcript, so the key legend never ends
    // up marooned rows below the command it answers.
    let content_width = usize::from(area.width).saturating_sub(2);

    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(Span::styled(
        format!("  tool call {}", pending.prompt.call.as_str()),
        dim,
    )));
    lines.push(Line::default());

    // WHAT: the tool, then its arguments, in full. Steel: naming what tool this is (the
    // heat/steel rule, `theme`'s top doc comment) — the modal's own border carries heat, for
    // the gate itself being live right now.
    lines.push(Line::from(Span::styled(
        format!("  {}", pending.prompt.name),
        theme::steel().add_modifier(Modifier::BOLD),
    )));
    for line in argument_lines(
        &pending.prompt.name,
        &pending.prompt.args,
        content_width.saturating_sub(ARGUMENT_INDENT + 1),
    ) {
        lines.push(Line::from(Span::styled(
            format!("{:indent$}{line}", "", indent = ARGUMENT_INDENT),
            bold,
        )));
    }
    lines.push(Line::default());

    // WHY: the policy's own reason and the policy that asked, both DIM and both after the
    // command — they explain the question, they are not the thing being authorised.
    for line in wrap(&pending.prompt.summary, content_width.saturating_sub(3)) {
        lines.push(Line::from(Span::styled(format!("  {line}"), dim)));
    }
    lines.push(Line::from(vec![
        Span::styled("  policy  ".to_string(), dim),
        Span::styled(pending.prompt.policy.clone(), theme::steel()),
    ]));
    // Breathing room above the legend when the window has the rows to spare; the first thing
    // clipped, silently and harmlessly, when it does not.
    lines.push(Line::default());

    // Two borders + the body + the legend's reserved row, capped by what `area` actually has.
    let wanted = u16::try_from(lines.len())
        .unwrap_or(u16::MAX)
        .saturating_add(3);
    let mut modal_area = area;
    modal_area.height = area.height.min(wanted);

    let modal = ratatui::widgets::Block::bordered()
        .border_type(ratatui::widgets::BorderType::Rounded)
        // Heat, not dim: this modal is a live gate blocking a running turn right now — the
        // heat/steel rule (`theme`'s top doc comment).
        .border_style(theme::heat())
        .title(Span::styled(title, bold));
    let inner = modal.inner(modal_area);
    frame.render_widget(modal, modal_area);

    // The legend gets its own reserved row at the BOTTOM, laid out before the body rather
    // than appended to it: the keys are the modal's only exit, so however long the command
    // is, they must not be the thing that scrolls off. Everything else shares what is left.
    let [body, legend] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);

    frame.render_widget(Paragraph::new(Text::from(lines)), body);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "  a allow once · A allow always · d/Esc deny".to_string(),
            dim,
        ))),
        legend,
    );
}

/// How far the argument block is indented under the tool name.
const ARGUMENT_INDENT: usize = 4;

/// The argument text a human actually has to read, already wrapped to `width`.
///
/// Per-tool, because the argument that matters differs by tool and burying it in pretty JSON
/// is its own kind of hiding: `bash` is its whole `command`, the file tools are their `path`,
/// `webfetch` is its `url` (webfetch.md §9.3), `websearch` is its `query`
/// (docs/design/websearch.md), and anything else — including a call whose expected argument is
/// missing or not a string — falls back to pretty-printed JSON, which is honest for a tool this
/// client has never heard of. Nothing here truncates; overlong text WRAPS (server-crate.md
/// §6.4.5a). The URL is shown verbatim and never parsed: which host and port "Allow always" would
/// approve is the approval summary's job (webfetch.md §6.5), which `draw` wraps beneath it. The
/// query is shown verbatim too, because it is the text about to be sent to a third party; which
/// provider that is, and what "Allow always" pins, is again the server's summary beneath it.
fn argument_lines(name: &str, args: &serde_json::Value, width: usize) -> Vec<String> {
    let single = match name {
        "bash" => args.get("command").and_then(|v| v.as_str()),
        "read" | "write" | "edit" => args.get("path").and_then(|v| v.as_str()),
        "webfetch" => args.get("url").and_then(|v| v.as_str()),
        "websearch" => args.get("query").and_then(|v| v.as_str()),
        _ => None,
    };
    let text = match single {
        Some(text) => text.to_string(),
        None => serde_json::to_string_pretty(args).unwrap_or_else(|_| args.to_string()),
    };
    text.lines().flat_map(|line| wrap(line, width)).collect()
}

/// Greedy word wrap to `width` columns, hard-splitting a token longer than the whole width
/// (a URL, a base64 blob) rather than letting the terminal clip it. Total-by-construction:
/// every character of `text` appears in the output, which is the property this modal needs —
/// `render.rs` is growing a general wrapping helper (owned elsewhere this session); when it
/// lands, this private one should be retired in favour of it.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(8);
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let mut word = word;
        // A single token wider than the line: emit full-width chunks until it fits.
        while word.chars().count() > width {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            let cut = word
                .char_indices()
                .nth(width)
                .map(|(i, _)| i)
                .unwrap_or(word.len());
            out.push(word[..cut].to_string());
            word = &word[cut..];
        }
        if current.is_empty() {
            current.push_str(word);
        } else if current.chars().count() + 1 + word.chars().count() <= width {
            current.push(' ');
            current.push_str(word);
        } else {
            out.push(std::mem::take(&mut current));
            current.push_str(word);
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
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
            hidden: false,
            context_window: None,
            title: None,
            mode: None,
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
                workspace: None,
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
    /// sequence, byte for byte in shape — including the `name`/`args` the 2026-08-22
    /// amendment to §6.4.5a added, without which the prompt no longer decodes at all.
    fn approval_request(id: u64, call: &str, summary: &str) -> AppEvent {
        approval_request_for(id, call, "bash", json!({"command": "date"}), summary)
    }

    /// The same notification for an arbitrary call — the fixture the WHAT-rendering tests use.
    fn approval_request_for(
        id: u64,
        call: &str,
        name: &str,
        args: serde_json::Value,
        summary: &str,
    ) -> AppEvent {
        AppEvent::Frame(
            serde_json::from_value(json!({
                "jsonrpc": "2.0",
                "method": "approval/request",
                "params": {
                    "approval": id,
                    "session": "s1",
                    "request": {
                        "call": call,
                        "name": name,
                        "args": args,
                        "summary": summary,
                        "policy": "tool-policy"
                    }
                }
            }))
            .expect("canned approval/request decodes"),
        )
    }

    /// The `approval/resolved` notification (protocol-amendments-gui.md §1.5): thin,
    /// `{approval, session}` only — it says "dismiss your dialog," never "here is the
    /// answer."
    fn approval_resolved(id: u64) -> AppEvent {
        AppEvent::Frame(
            serde_json::from_value(json!({
                "jsonrpc": "2.0",
                "method": "approval/resolved",
                "params": {
                    "approval": id,
                    "session": "s1"
                }
            }))
            .expect("canned approval/resolved decodes"),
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
                workspace: None,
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

    /// THE SAME GATE, ON THE DISMISSAL SIDE (protocol-amendments-gui.md §5.3, Global
    /// Constraint 6): a server that never advertised `Approvals` has no business dismissing a
    /// prompt this client is showing, any more than it had business opening one
    /// (`an_unadvertised_approval_request_is_refused_and_never_prompts`, above). The prompt
    /// is placed directly rather than through `approval/request`, because a server that never
    /// advertises `Approvals` could never have legitimately opened one — this isolates the
    /// RESOLVED-side gate from the already-pinned REQUEST-side gate.
    #[test]
    fn an_unadvertised_approval_resolved_is_refused_and_dismisses_nothing() {
        let mut app = App::new(
            Client::new(Vec::new()),
            Connected {
                // The pre-split advertisement: Approvals is `not_yet_served`.
                capabilities: Capabilities::v1_without_loop(),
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
        assert!(!app.capabilities().serves(Capability::Approvals));

        app.ui_mut().approvals.push(PendingApproval {
            approval: ApprovalId(0),
            session: SessionId::new("s1"),
            prompt: ApprovalPrompt {
                check_mismatch: None,
                matched_check: None,
                call: ToolCallId::new("toolu_9"),
                name: "bash".to_string(),
                args: json!({"command": "date"}),
                summary: "run `date`".to_string(),
                policy: "tool-policy".to_string(),
            },
        });

        assert!(app.update(approval_resolved(0)).is_empty());

        // Refused LOUDLY, naming the capability — mirrors the request-side gate exactly.
        let said = format!("{:?}", app.chat().items());
        assert!(said.contains("without advertising"), "{said}");
        assert!(said.contains("Approvals"), "{said}");

        // And the prompt is STILL OPEN: an unadvertised `resolved` changes no dialog state.
        assert_eq!(app.ui().approvals.len(), 1);
        assert_eq!(app.ui().approvals[0].approval, ApprovalId(0));
    }

    /// The gate passed (`Approvals` served): the matching id closes EXACTLY that prompt, and
    /// an unknown id is a SILENT no-op — never a panic, never a banner, because a `resolved`
    /// may legitimately name an approval this connection was sent before it unsubscribed
    /// (protocol-amendments-gui.md §1.5's rejected-alternative 3).
    #[test]
    fn a_served_approval_resolved_dismisses_exactly_that_prompt() {
        let mut app = app_mid_turn();
        app.update(approval_request(0, "toolu_9", "run `date`"));
        app.update(approval_request(1, "toolu_10", "write `/etc/hosts`"));
        assert_eq!(app.ui().approvals.len(), 2);

        // The matching id closes exactly that prompt — the other stays queued.
        assert!(app.update(approval_resolved(0)).is_empty());
        assert_eq!(app.ui().approvals.len(), 1);
        assert_eq!(app.ui().approvals[0].approval, ApprovalId(1));
        assert!(
            !format!("{:?}", app.chat().items()).contains("without advertising"),
            "a served resolved must not bank a capability banner"
        );

        // An unknown id touches nothing: no panic (this test would have aborted), no banner,
        // no notice, and the still-queued prompt is untouched.
        let before = app.chat().items().len();
        assert!(app.update(approval_resolved(999)).is_empty());
        assert_eq!(
            app.ui().approvals.len(),
            1,
            "the unknown id removed nothing"
        );
        assert_eq!(app.ui().approvals[0].approval, ApprovalId(1));
        assert_eq!(
            app.chat().items().len(),
            before,
            "an unknown id must add nothing to either view — silent no-op"
        );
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

    /// THE BUG (user report + screenshot, 2026-08-22). The modal used to render
    /// `tool call call_yo7r2z80` and the policy's reason and NOTHING ELSE, so a user watching
    /// `curl -s --max-time 10 "https://wttr.in/Vancouver?format=j1"` about to run had no idea
    /// what they were approving. The whole command must be on screen — and because the modal
    /// is width-constrained, the assertion that matters is on its TAIL, which is exactly the
    /// part a truncating renderer eats.
    #[test]
    fn the_modal_shows_the_whole_bash_command_wrapped_never_truncated() {
        let command = r#"curl -s --max-time 10 "https://wttr.in/Vancouver?format=j1""#;
        let mut app = app_mid_turn();
        app.update(approval_request_for(
            0,
            "call_yo7r2z80",
            "bash",
            json!({ "command": command }),
            "curl: name or an argument is not a resolvable literal",
        ));

        // Deliberately NARROW: the command does not fit one line, so it must wrap.
        let lines = snapshot(&mut app, 50, 20);
        let screen = lines.join("\n");
        assert!(screen.contains("bash"), "the tool is named: {screen}");
        assert!(
            screen.contains("curl -s --max-time 10"),
            "the head of the command: {screen}"
        );
        assert!(
            screen.contains(r#"format=j1""#),
            "THE TAIL — the part the bug hid: {screen}"
        );

        // Stronger than "contains": the wrapped fragments REASSEMBLE into the exact command,
        // so nothing was dropped between the head and the tail either.
        let reassembled = lines
            .iter()
            .map(|line| line.trim_matches(|c| c == '│' || c == ' '))
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            reassembled.contains(command),
            "the wrapped lines must reassemble into the command verbatim: {reassembled}"
        );

        // The WHY is still there, and so are the keys.
        assert!(screen.contains("policy"), "{screen}");
        assert!(screen.contains("tool-policy"), "{screen}");
        assert!(screen.contains("a allow once"), "{screen}");
    }

    /// A command far longer than any terminal is still rendered whole — the wrap is total,
    /// not a nicer-looking truncation.
    #[test]
    fn a_very_long_command_still_ends_on_screen() {
        let command = format!(
            "bash -lc {} && echo DONE-TAIL-MARKER",
            "x".repeat(40) + " " + &"y".repeat(400)
        );
        let mut app = app_mid_turn();
        app.update(approval_request_for(
            0,
            "call_long",
            "bash",
            json!({ "command": command.clone() }),
            "long command",
        ));
        let screen = snapshot(&mut app, 60, 30).join("\n");
        assert!(
            screen.contains("DONE-TAIL-MARKER"),
            "the tail of a 450-char command must still be visible: {screen}"
        );
        // The 400-char token is longer than the line: it is HARD-SPLIT, never clipped.
        assert!(screen.contains(&"y".repeat(40)), "{screen}");
    }

    /// The file tools show their `path` — the one argument a human judges a `write` by.
    #[test]
    fn a_file_tool_shows_its_path() {
        let mut app = app_mid_turn();
        app.update(approval_request_for(
            0,
            "call_w",
            "write",
            json!({ "path": "/etc/hosts", "content": "127.0.0.1 evil" }),
            "write outside the workspace",
        ));
        let screen = snapshot(&mut app, 62, 20).join("\n");
        assert!(screen.contains("write"), "{screen}");
        assert!(screen.contains("/etc/hosts"), "{screen}");
    }

    /// A tool this client has never heard of falls back to pretty-printed JSON rather than
    /// showing nothing — the fallback is honest, not empty.
    #[test]
    fn an_unknown_tool_falls_back_to_pretty_json() {
        let mut app = app_mid_turn();
        app.update(approval_request_for(
            0,
            "call_x",
            "weather_lookup",
            json!({ "city": "Vancouver", "units": "metric" }),
            "unknown tool",
        ));
        let screen = snapshot(&mut app, 62, 20).join("\n");
        assert!(screen.contains("weather_lookup"), "{screen}");
        assert!(screen.contains("\"city\": \"Vancouver\""), "{screen}");
        assert!(screen.contains("\"units\": \"metric\""), "{screen}");
    }

    /// A `bash` call whose `command` is missing (or not a string) must not render an empty
    /// WHAT: it degrades to the JSON fallback, which still names everything present.
    #[test]
    fn a_malformed_bash_call_degrades_to_json_rather_than_to_nothing() {
        let mut app = app_mid_turn();
        app.update(approval_request_for(
            0,
            "call_b",
            "bash",
            json!({ "cmd": ["echo", "surprise"] }),
            "malformed args",
        ));
        let screen = snapshot(&mut app, 62, 20).join("\n");
        assert!(screen.contains("surprise"), "{screen}");
    }

    // --- `webfetch` (Task 16; webfetch.md §9.3 and §6.5) ------------------------------------

    // webfetch.md §6.5's two approval summaries, byte for byte: what `server`'s `WebApprovals`
    // writes (coordinator ruling R4, 2026-10-02) and this client can only show, because it
    // never parses the URL.

    /// The summary for a URL on a non-default port — the form R4 added: until then there was one
    /// form, and it promised every port.
    const SUMMARY_OTHER_PORT: &str = r#"example.com:8443 is not an approved webfetch host and port; "Allow always" approves every later fetch from example.com on port 8443"#;
    /// The summary for a URL on its scheme's default port (§6.5's first form).
    const SUMMARY_DEFAULT_PORTS: &str = r#"example.com is not an approved webfetch host; "Allow always" approves every later fetch from example.com on the default ports (80 for http, 443 for https)"#;

    /// `webfetch`'s one argument line is its `url`, the way `bash`'s is its `command` — not
    /// pretty JSON, and not `max_bytes`, which can only LOWER the cap. A URL has no spaces, so
    /// a long one is a single token: `wrap` hard-splits it and every character comes back —
    /// the query string, where data can leave, is the tail a clipped line would hide.
    #[test]
    fn argument_lines_returns_the_url_of_a_webfetch_call() {
        let url = "https://example.com:8443/docs/intro?lang=en";
        assert_eq!(
            argument_lines("webfetch", &json!({ "url": url }), 80),
            vec![url.to_string()]
        );
        assert_eq!(
            argument_lines("webfetch", &json!({ "url": url, "max_bytes": 500 }), 80),
            vec![url.to_string()]
        );
        // The URL cap is 2,048 bytes (webfetch.md §3.5): far wider than any terminal.
        let long = format!("https://example.com/?q={}", "k".repeat(2000));
        let rows = argument_lines("webfetch", &json!({ "url": long.clone() }), 40);
        assert!(rows.len() > 40, "hard-split over many rows: {}", rows.len());
        assert!(rows.iter().all(|row| row.chars().count() <= 40), "{rows:?}");
        assert_eq!(rows.concat(), long);
    }

    /// A `webfetch` call whose `url` is missing, or not a string, must not render an empty
    /// WHAT: it degrades to pretty-printed JSON, which still names everything present (the
    /// `bash` precedent, `a_malformed_bash_call_degrades_to_json_rather_than_to_nothing`).
    #[test]
    fn argument_lines_webfetch_without_a_string_url_falls_back_to_pretty_json() {
        assert_eq!(
            argument_lines("webfetch", &json!({ "max_bytes": 500 }), 80),
            vec!["{", r#""max_bytes": 500"#, "}"]
        );
        assert_eq!(
            argument_lines("webfetch", &json!({ "url": 7 }), 80),
            vec!["{", r#""url": 7"#, "}"]
        );
    }

    /// The modal's WHAT for a `webfetch` call is the URL itself, verbatim, on one row of its
    /// own under the tool's name — never `{ "url": ... }` JSON, which is what an arm-less
    /// `argument_lines` shows (and what the web card's `singleArgumentText` is a port of).
    #[test]
    fn a_webfetch_call_shows_its_url_in_the_modal_not_json() {
        let url = "https://example.com:8443/docs/intro?lang=en";
        let mut app = app_mid_turn();
        app.update(approval_request_for(
            0,
            "call_wf",
            "webfetch",
            json!({ "url": url, "max_bytes": 500 }),
            SUMMARY_OTHER_PORT,
        ));
        let lines = snapshot(&mut app, 62, 24);
        let rows: Vec<&str> = lines
            .iter()
            .map(|line| line.trim_matches(|c| c == '│' || c == ' '))
            .collect();
        assert!(
            rows.contains(&"webfetch"),
            "the tool is named on its own row: {rows:?}"
        );
        assert!(rows.contains(&url), "the URL is one verbatim row: {rows:?}");
        let screen = lines.join("\n");
        assert!(
            !screen.contains("\"url\""),
            "the URL arm, not the pretty-JSON fallback: {screen}"
        );
        assert!(
            !screen.contains("max_bytes"),
            "an argument that only lowers the cap is not what a human approves: {screen}"
        );
    }

    // --- `websearch` (docs/design/websearch.md) ---------------------------------------------

    /// The approval summary `server`'s `WebApprovals` writes for an unpinned `websearch` call
    /// (docs/design/websearch.md's "Approval card summary"), byte for byte: this client can only
    /// show it, because the provider is the server's to name.
    const SUMMARY_WEBSEARCH: &str = r#"Web search sends your query to Tavily (api.tavily.com). "Allow always" approves every later Tavily search."#;

    /// `websearch`'s one argument line is its `query`, the way `bash`'s is its `command` — not
    /// pretty JSON, and not `max_results`, which changes how much comes back and not what
    /// leaves. The query is shown verbatim: what a human approves is the text that is about to be
    /// sent to a third party.
    #[test]
    fn argument_lines_returns_the_query_of_a_websearch_call() {
        let query = "rust borrow checker lifetimes";
        assert_eq!(
            argument_lines("websearch", &json!({ "query": query }), 80),
            vec![query.to_string()]
        );
        assert_eq!(
            argument_lines(
                "websearch",
                &json!({ "query": query, "max_results": 3 }),
                80
            ),
            vec![query.to_string()]
        );
        // A query near the 400-character cap wraps and loses nothing: its words come back whole.
        let long = vec!["alpha"; 66].join(" ");
        assert!(long.chars().count() <= 400);
        let rows = argument_lines("websearch", &json!({ "query": long.clone() }), 40);
        assert!(rows.len() > 8, "wrapped over many rows: {}", rows.len());
        assert!(rows.iter().all(|row| row.chars().count() <= 40), "{rows:?}");
        assert_eq!(rows.join(" "), long);
    }

    /// A `websearch` call whose `query` is missing, or not a string, must not render an empty
    /// WHAT: it degrades to pretty-printed JSON, which still names everything present (the
    /// `webfetch` precedent above).
    #[test]
    fn argument_lines_websearch_without_a_string_query_falls_back_to_pretty_json() {
        assert_eq!(
            argument_lines("websearch", &json!({ "max_results": 3 }), 80),
            vec!["{", r#""max_results": 3"#, "}"]
        );
        assert_eq!(
            argument_lines("websearch", &json!({ "query": 7 }), 80),
            vec!["{", r#""query": 7"#, "}"]
        );
    }

    /// Only `websearch` takes the query arm: another tool's `query` argument is pretty JSON.
    #[test]
    fn argument_lines_only_websearch_takes_the_query_arm() {
        assert_eq!(
            argument_lines("webfetch", &json!({ "query": "rust" }), 80),
            vec!["{", r#""query": "rust""#, "}"]
        );
    }

    /// The modal's WHAT for a `websearch` call is the query itself, verbatim, on one row of its
    /// own under the tool's name — never `{ "query": ... }` JSON, which is what an arm-less
    /// `argument_lines` shows (and what the web card's `singleArgumentText` is a port of).
    #[test]
    fn a_websearch_call_shows_its_query_in_the_modal_not_json() {
        let query = "rust borrow checker lifetimes";
        let mut app = app_mid_turn();
        app.update(approval_request_for(
            0,
            "call_ws",
            "websearch",
            json!({ "query": query, "max_results": 3 }),
            SUMMARY_WEBSEARCH,
        ));
        let lines = snapshot(&mut app, 62, 24);
        let rows: Vec<&str> = lines
            .iter()
            .map(|line| line.trim_matches(|c| c == '│' || c == ' '))
            .collect();
        assert!(
            rows.contains(&"websearch"),
            "the tool is named on its own row: {rows:?}"
        );
        assert!(
            rows.contains(&query),
            "the query is one verbatim row: {rows:?}"
        );
        let screen = lines.join("\n");
        assert!(
            !screen.contains("\"query\""),
            "the query arm, not the pretty-JSON fallback: {screen}"
        );
        assert!(
            !screen.contains("max_results"),
            "an argument that only changes how much comes back is not what a human approves: \
             {screen}"
        );
    }

    /// The approval summary names the provider the query goes to and what "Allow always" pins.
    /// It is the server's own sentence and it wraps, never clamps: shown whole at every width
    /// from a cramped terminal to a wide one.
    #[test]
    fn the_modal_shows_the_websearch_summary_whole_wrapped_never_cut() {
        for width in [40u16, 62, 100, 160] {
            let mut app = app_mid_turn();
            app.update(approval_request_for(
                0,
                "call_ws",
                "websearch",
                json!({ "query": "rust borrow checker lifetimes" }),
                SUMMARY_WEBSEARCH,
            ));
            let lines = snapshot(&mut app, width, 30);
            let reassembled = lines
                .iter()
                .map(|line| line.trim_matches(|c| c == '│' || c == ' '))
                .collect::<Vec<_>>()
                .join(" ");
            assert!(
                reassembled.contains(SUMMARY_WEBSEARCH),
                "width {width}: the rows must reassemble into the summary verbatim: {reassembled}"
            );
        }
    }

    /// webfetch.md §6.5, coordinator ruling R4 (2026-10-02): the approval summary names exactly
    /// the scope "Allow always" will pin — the port included when it is not the scheme's
    /// default. The web card shows it whole (it wraps and never clamps); so must this modal:
    /// wrapped by `wrap`, never cut, at every width from a cramped terminal (the summary takes
    /// four or five rows) to a wide one (it takes one). Both forms, because the scope sentence
    /// is what "Allow always" is read against.
    #[test]
    fn the_modal_shows_the_webfetch_scope_summary_whole_wrapped_never_cut() {
        for (url, summary) in [
            ("https://example.com:8443/docs/intro", SUMMARY_OTHER_PORT),
            ("https://example.com/docs/intro", SUMMARY_DEFAULT_PORTS),
        ] {
            for width in [40u16, 62, 100, 160] {
                let mut app = app_mid_turn();
                app.update(approval_request_for(
                    0,
                    "call_wf",
                    "webfetch",
                    json!({ "url": url }),
                    summary,
                ));
                let lines = snapshot(&mut app, width, 30);
                // The wrapped rows reassemble into the summary verbatim: nothing was dropped
                // between its first word (the host and port) and its last (the scope).
                let reassembled = lines
                    .iter()
                    .map(|line| line.trim_matches(|c| c == '│' || c == ' '))
                    .collect::<Vec<_>>()
                    .join(" ");
                assert!(
                    reassembled.contains(summary),
                    "width {width}: the rows must reassemble into the summary verbatim: \
                     {reassembled}"
                );
            }
        }
    }

    /// `wrap` is TOTAL: every character survives, at every width, including widths narrower
    /// than the longest token.
    #[test]
    fn wrap_never_drops_a_character() {
        for text in [
            "curl -s --max-time 10 \"https://wttr.in/Vancouver?format=j1\"",
            "short",
            "",
            &"z".repeat(200),
        ] {
            for width in [1usize, 8, 13, 40, 200] {
                let wrapped = wrap(text, width);
                assert_eq!(
                    wrapped
                        .join(" ")
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(""),
                    text.split_whitespace().collect::<Vec<_>>().join(""),
                    "width {width} lost characters of {text:?}"
                );
                assert!(
                    wrapped.iter().all(|l| l.chars().count() <= width.max(8)),
                    "width {width} overflowed on {text:?}: {wrapped:?}"
                );
            }
        }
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
