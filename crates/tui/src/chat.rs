//! The chat projection — the v2 transcript model (spec tui-crate.md §5 (v2)).
//!
//! The wire log stays append-only and untouched (`transcript.rs` keeps it whole for the
//! `/wire` raw view); this module PROJECTS incoming events into the chat items a coding
//! assistant's transcript shows: user blocks, assistant text, tool-call cards, and the few
//! journal facts worth a line (a non-completed turn, a harness error). Everything else the
//! journal logs is bookkeeping and stays hidden from the chat view — the same move
//! `ContextView` makes over the log, applied to presentation (spec §5 (v2)).
//!
//! One deliberate exception to append-only lives here: a [`ToolCard`] updates **in place**
//! when its `ToolResult` arrives, matched by `ToolCallId`. That is presentation state, not
//! log state — the log the projection reads is still append-only, exactly as a projection's
//! `Shadow` handling is (spec §5 (v2)). The card index is a reverse `Vec` scan, never a
//! `HashMap` (workspace invariant: no `HashMap` anywhere order can reach output).

use hephaestus_events::{
    ContentBlock, Event, EventBody, JournalEvent, ShadowCause, SurfaceEvent, SyntheticReason,
    ToolCallId, TurnEndReason, TurnId, UserOrigin,
};
use hephaestus_protocol::{ContextView, RepairAction, RpcError};

/// How many preview lines an `Ok` tool result shows on its card — the brief's "first ~3
/// lines for Ok bash output" (tui-crate.md §5 (v2)).
pub const PREVIEW_LINES: usize = 3;

/// Character budget for a tool card's args summary — the brief's "compact JSON truncated
/// ~60 chars" (tui-crate.md §5 (v2)); applied to every summary so a pathological one-line
/// bash command cannot swallow the row either.
pub const SUMMARY_MAX_CHARS: usize = 60;

/// A tool-call card's lifecycle (spec §5 (v2)): declared `Running` when its
/// `AssistantMessage` lands, resolved in place when the matching `ToolResult` arrives.
///
/// Because today's server flushes a turn's events as one burst after the turn returns
/// (spec §4), cards typically resolve within the same burst; the `Running` state still
/// renders during the subscribe replay's interleaving and is what future streaming updates.
#[derive(Clone, PartialEq, Debug)]
pub enum ToolCardState {
    /// The call is declared but its result has not arrived.
    Running,
    /// The result landed `Ok`; `preview` holds the short outcome lines the card shows.
    Ok {
        /// At most [`PREVIEW_LINES`] lines (plus a trailing "… (+N more lines)" marker), or
        /// the "N lines" digest for `read` (spec §5 (v2)).
        preview: Vec<String>,
    },
    /// The result landed `Failed { message }`.
    Failed {
        /// The failure message the result carried.
        message: String,
    },
    /// The result landed `Synthetic` — the call was skipped, not run.
    Skipped {
        /// Why the harness skipped it.
        reason: SyntheticReason,
        /// The synthetic result's message.
        message: String,
    },
}

/// One tool-call card (spec §5 (v2)): `⠋ bash: cargo test` while running, `✓`/`✗`/`⊘` once
/// resolved.
#[derive(Clone, PartialEq, Debug)]
pub struct ToolCard {
    /// The call id — the in-place update's match key.
    pub call: ToolCallId,
    /// The tool name, as the `AssistantMessage` declared it.
    pub name: String,
    /// The per-tool args digest ([`args_summary`]).
    pub summary: String,
    /// Where the call is in its lifecycle.
    pub state: ToolCardState,
}

/// A user chat item's delivery state — the LOCAL ECHO lifecycle (spec §5.6 (v2): the chat
/// projection is presentation state, deterministically rebuildable from the stream; a
/// pending echo is exactly such view state, never log state). A submit echoes into the
/// chat immediately as `Pending`; the server's `UserMessage(origin Human)` event for it —
/// the turn burst, or the append confirmation replay — RECONCILES it to `Confirmed` in
/// place. An echo that can no longer confirm (the wire died, the submit's reply was an
/// error) becomes `Failed` rather than silently implying delivery.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EchoState {
    /// Event-backed: the server's `UserMessage(origin Human)` for this text arrived (or
    /// the item was projected straight from the event, replay included).
    Confirmed,
    /// Locally echoed at submit/queue time; the confirming event has not arrived yet.
    Pending,
    /// The echo will never confirm — the connection closed or the submit's reply was an
    /// error before any confirming event. Rendered with an honest marker, never dropped.
    Failed,
}

/// One item in the chat view (spec §5 (v2)). Data, not lines: rendering happens at draw
/// time in `render.rs`, so this model stays free of widget types — the same discipline as
/// `transcript.rs`.
#[derive(Clone, PartialEq, Debug)]
pub enum ChatItem {
    /// A human user message — the styled "you" block.
    User {
        /// The message's text content, joined.
        text: String,
        /// Local-echo delivery state (spec §5.6 (v2): presentation state, see
        /// [`EchoState`]). Event-projected items are born `Confirmed`.
        echo: EchoState,
    },
    /// A non-human `UserMessage` (steer / follow-up / project instructions / synthetic) —
    /// a dim one-liner labeled by origin (spec §5 (v2)).
    OriginNote {
        /// Where the injected message came from.
        origin: UserOrigin,
        /// Its text content, joined (rendered as one truncated line).
        text: String,
    },
    /// Assistant output: thinking rendered dim/italic before the text (spec §5 (v2)).
    Assistant {
        /// Joined `ContentBlock::Thinking` text ("" when none).
        thinking: String,
        /// Joined `ContentBlock::Text` text ("" when none).
        text: String,
    },
    /// A tool-call card, appended in the `AssistantMessage`'s declared order and updated in
    /// place by its `ToolResult` (spec §5 (v2)).
    Tool(ToolCard),
    /// The dim "session started · N tools" line the `Preamble` projects to (spec §5 (v2)).
    SessionStart {
        /// How many tools the preamble's catalog snapshot holds.
        tools: usize,
    },
    /// A `Shadow` surface event — the dim "context compacted (…)" notice (spec §5 (v2)).
    Compacted {
        /// Why the shadowing happened; rendered as the notice's parenthetical.
        cause: ShadowCause,
    },
    /// A turn that ended by anything other than completion says so (spec §5 (v2):
    /// `TurnEnded { reason != Completed }` is one of the few journal events shown).
    TurnNote {
        /// The turn that ended.
        turn: TurnId,
        /// Why it ended (never `Completed` — completed turns are silent).
        reason: TurnEndReason,
    },
    /// A local notice line (command results, refusals, the honest no-provider explanation).
    Notice(String),
    /// A warning line — `ErrorOccurred` / `RetryScheduled` / `RequestFailed` journal events
    /// carry the harness error message here (spec §5 (v2)).
    Warning(String),
    /// A server-typed RPC error, rendered via `render::render_error`.
    Error(RpcError),
    /// Repairs announced by `session/resume` (a crash-recovered session announces its
    /// repair; rendered via `render::render_repairs`).
    Repairs(Vec<RepairAction>),
    /// A `ContextView` from `/context` (rendered via `render::render_context`).
    Context(ContextView),
    /// A raw event fetched by `/log` or `/seq` — inspector output, rendered via
    /// `render::render_event` even in the chat view so the provenance walk stays usable
    /// without toggling `/wire` (spec §5 (v2)).
    RawEvent(Event),
}

/// The chat view's item list. Append-mostly: the in-place mutations are
/// [`ChatLog::push_event`]'s tool-card resolution (see the module doc) and the local-echo
/// reconciliation ([`EchoState`]) — both presentation state over an untouched log
/// (spec §5.6 (v2)). Items are never removed or reordered, so the pending-echo indices
/// stay valid for the log's whole life.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct ChatLog {
    items: Vec<ChatItem>,
    /// Indices of `User` items still in [`EchoState::Pending`], oldest first — a `Vec`,
    /// never a `HashMap` (workspace invariant), and per-session by construction: a session
    /// switch installs a fresh `ChatLog` (`App::set_session`), so a replay-from-0 can
    /// never be eaten by another session's stale echoes.
    pending_echoes: Vec<usize>,
}

impl ChatLog {
    /// An empty chat log.
    pub fn new() -> Self {
        ChatLog::default()
    }

    /// All items, in append order.
    pub fn items(&self) -> &[ChatItem] {
        &self.items
    }

    /// The most recently appended item, if any.
    pub fn last(&self) -> Option<&ChatItem> {
        self.items.last()
    }

    /// Number of items.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether the chat holds no items yet.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Append one local item at the tail.
    pub fn push(&mut self, item: ChatItem) {
        self.items.push(item);
    }

    /// INSTANT LOCAL ECHO (spec §5.6 (v2)): append `text` as a pending user item, shown
    /// immediately on submit — before any server frame — and reconciled in place when its
    /// `UserMessage(origin Human)` event arrives ([`ChatLog::push_event`]). The caller
    /// (app.rs) echoes only submits that will actually be sent: a refused third-while-
    /// queued submit echoes nothing.
    pub fn push_pending_echo(&mut self, text: impl Into<String>) {
        self.pending_echoes.push(self.items.len());
        self.items.push(ChatItem::User {
            text: text.into(),
            echo: EchoState::Pending,
        });
    }

    /// Whether any local echo is still awaiting its confirming event.
    pub fn has_pending_echoes(&self) -> bool {
        !self.pending_echoes.is_empty()
    }

    /// Mark the OLDEST pending echo [`EchoState::Failed`] — the app layer calls this when
    /// the in-flight submit's reply is an error (the message did not run; for the
    /// no-provider rejection it was not even logged — spec §5.7 (v2)). Oldest is correct
    /// because echoes confirm oldest-first: the in-flight submit's echo is always the
    /// oldest unconfirmed one.
    pub fn fail_oldest_pending_echo(&mut self) {
        if !self.pending_echoes.is_empty() {
            let index = self.pending_echoes.remove(0);
            if let ChatItem::User { echo, .. } = &mut self.items[index] {
                *echo = EchoState::Failed;
            }
        }
    }

    /// Mark EVERY pending echo [`EchoState::Failed`] — the `ServerClosed` path: the wire
    /// is gone, so neither the in-flight submit nor the queued line can ever confirm;
    /// leaving them pending would imply delivery (spec §5.6 (v2)'s honesty, applied to the
    /// echo).
    pub fn fail_all_pending_echoes(&mut self) {
        for index in std::mem::take(&mut self.pending_echoes) {
            if let ChatItem::User { echo, .. } = &mut self.items[index] {
                *echo = EchoState::Failed;
            }
        }
    }

    /// RECONCILE one arriving `UserMessage(origin Human)` against the pending echoes:
    /// consume the OLDEST pending echo whose text matches — replaced in place, so ordering
    /// is stable and the echo becomes the event-backed item — instead of pushing a
    /// duplicate. No match (a resume replay, another client's message) appends normally.
    fn confirm_or_push_user(&mut self, text: String) {
        let matched = self.pending_echoes.iter().position(|&index| {
            matches!(&self.items[index], ChatItem::User { text: t, echo: EchoState::Pending } if *t == text)
        });
        match matched {
            Some(position) => {
                let index = self.pending_echoes.remove(position);
                self.items[index] = ChatItem::User {
                    text,
                    echo: EchoState::Confirmed,
                };
            }
            None => self.push(ChatItem::User {
                text,
                echo: EchoState::Confirmed,
            }),
        }
    }

    /// Project one wire event into the chat (spec §5 (v2)) — the projection table of the
    /// module doc. The `SurfaceEvent` match names all five variants, no wildcard (workspace
    /// invariant); the `JournalEvent` match names the shown variants and hides the rest
    /// deliberately (journal events are bookkeeping — `Metric` accumulation is the app
    /// layer's, before this call).
    pub fn push_event(&mut self, event: &Event) {
        match &event.body {
            EventBody::Surface(surface) => match surface {
                SurfaceEvent::Preamble(p) => self.push(ChatItem::SessionStart {
                    tools: p.tools.len(),
                }),
                SurfaceEvent::UserMessage(m) => {
                    let text = text_of(&m.content);
                    match m.origin {
                        // A human message may already be on screen as a local echo — the
                        // reconcile consumes it instead of duplicating (spec §5.6 (v2)).
                        UserOrigin::Human => self.confirm_or_push_user(text),
                        origin => self.push(ChatItem::OriginNote { origin, text }),
                    }
                }
                SurfaceEvent::AssistantMessage(m) => {
                    let thinking = thinking_of(&m.content);
                    let text = text_of(&m.content);
                    if !thinking.is_empty() || !text.is_empty() {
                        self.push(ChatItem::Assistant { thinking, text });
                    }
                    // One card per declared call, in declared order (spec §5 (v2)).
                    for call in &m.calls {
                        self.push(ChatItem::Tool(ToolCard {
                            call: call.id.clone(),
                            name: call.name.clone(),
                            summary: args_summary(&call.name, &call.args),
                            state: ToolCardState::Running,
                        }));
                    }
                }
                SurfaceEvent::ToolResult(r) => self.resolve_tool(r),
                SurfaceEvent::Shadow(s) => self.push(ChatItem::Compacted {
                    cause: s.cause.clone(),
                }),
            },
            EventBody::Journal(journal) => match journal {
                JournalEvent::TurnEnded { turn, reason } if *reason != TurnEndReason::Completed => {
                    self.push(ChatItem::TurnNote {
                        turn: *turn,
                        reason: *reason,
                    });
                }
                JournalEvent::ErrorOccurred { error } => {
                    self.push(ChatItem::Warning(error.message.clone()));
                }
                JournalEvent::RetryScheduled {
                    attempt,
                    delay_ms,
                    error,
                } => {
                    self.push(ChatItem::Warning(format!(
                        "retry {attempt} in {delay_ms} ms — {}",
                        error.message
                    )));
                }
                JournalEvent::RequestFailed { error, .. } => {
                    self.push(ChatItem::Warning(format!(
                        "request failed: {}",
                        error.message
                    )));
                }
                // Everything else the journal logs — turn/step bookkeeping, dispatch
                // timing, metrics (accumulated by the app layer into the status bar),
                // completed turn ends — is HIDDEN from the chat view by ruling
                // (spec §5 (v2)); it stays reachable whole through `/wire` and `/log`.
                _ => {}
            },
        }
    }

    /// Resolve the card for `result.call` in place — a reverse `Vec` scan for the newest
    /// still-running card with that id (no `HashMap`, workspace invariant). A result whose
    /// call was never declared (a log this client did not see the head of) is surfaced as a
    /// notice rather than dropped.
    fn resolve_tool(&mut self, result: &hephaestus_events::ToolResult) {
        let found = self.items.iter_mut().rev().find_map(|item| match item {
            ChatItem::Tool(card)
                if card.call == result.call && card.state == ToolCardState::Running =>
            {
                Some(card)
            }
            _ => None,
        });
        let Some(card) = found else {
            self.push(ChatItem::Notice(format!(
                "tool result for undeclared call {}",
                result.call.as_str()
            )));
            return;
        };
        card.state = match &result.outcome {
            hephaestus_events::ToolOutcome::Ok { content } => ToolCardState::Ok {
                preview: preview_of(&card.name, content),
            },
            hephaestus_events::ToolOutcome::Failed { message, .. } => ToolCardState::Failed {
                message: message.clone(),
            },
            hephaestus_events::ToolOutcome::Synthetic { reason, message } => {
                ToolCardState::Skipped {
                    reason: *reason,
                    message: message.clone(),
                }
            }
        };
    }
}

/// Joined `ContentBlock::Text` text; thinking blocks are excluded (they render separately).
fn text_of(blocks: &[ContentBlock]) -> String {
    blocks
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text { text } => Some(text.as_str()),
            ContentBlock::Thinking { .. } => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Joined `ContentBlock::Thinking` text.
fn thinking_of(blocks: &[ContentBlock]) -> String {
    blocks
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Thinking { text, .. } => Some(text.as_str()),
            ContentBlock::Text { .. } => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Truncate to [`SUMMARY_MAX_CHARS`] characters with an ellipsis, and flatten newlines so a
/// summary is always one line.
fn truncate_summary(text: &str) -> String {
    let one_line = text.replace('\n', " ⏎ ");
    let mut out: String = one_line.chars().take(SUMMARY_MAX_CHARS).collect();
    if one_line.chars().count() > SUMMARY_MAX_CHARS {
        out.push('…');
    }
    out
}

/// The per-tool args digest a card shows (spec §5 (v2)): `bash` → its `command`,
/// `read`/`write`/`edit` → their `path`, anything else → compact JSON truncated to
/// [`SUMMARY_MAX_CHARS`]. Matching is on the tool NAME because the args are opaque JSON —
/// the one place in the crate where a string, not a type, selects behavior; an unknown name
/// falls to the JSON arm, never to a panic.
pub fn args_summary(name: &str, args: &serde_json::Value) -> String {
    let picked = match name {
        "bash" => args.get("command").and_then(|v| v.as_str()),
        "read" | "write" | "edit" => args.get("path").and_then(|v| v.as_str()),
        _ => None,
    };
    match picked {
        Some(text) => truncate_summary(text),
        None => {
            let json = serde_json::to_string(args).unwrap_or_default();
            // `{}` / `null` args carry no information worth a summary slot.
            if json == "{}" || json == "null" {
                String::new()
            } else {
                truncate_summary(&json)
            }
        }
    }
}

/// The `Ok` outcome's preview lines (spec §5 (v2)): `read` digests to `"N lines"`; every
/// other tool shows the first [`PREVIEW_LINES`] output lines plus a `… (+N more lines)`
/// marker when the output is longer.
fn preview_of(name: &str, content: &[ContentBlock]) -> Vec<String> {
    let text = text_of(content);
    if name == "read" {
        return vec![format!("{} lines", text.lines().count())];
    }
    let all: Vec<&str> = text.lines().collect();
    let mut preview: Vec<String> = all
        .iter()
        .take(PREVIEW_LINES)
        .map(|l| l.to_string())
        .collect();
    if all.len() > PREVIEW_LINES {
        preview.push(format!("… (+{} more lines)", all.len() - PREVIEW_LINES));
    }
    preview
}

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_events::{
        AssistantMessage, ErrorClass, ErrorSource, HarnessError, Preamble, Recovery, Seq,
        SessionId, StepId, StopReason, SystemPrompt, Timestamp, ToolCallRef, ToolOutcome,
        ToolResult, ToolSchemaSnapshot, UserMessage,
    };
    use serde_json::json;

    fn event(body: EventBody) -> Event {
        Event {
            seq: Seq(0),
            session: SessionId::new("s1"),
            at: Timestamp(0),
            body,
        }
    }

    fn assistant_with_calls(text: &str, calls: Vec<ToolCallRef>) -> Event {
        event(EventBody::Surface(SurfaceEvent::AssistantMessage(
            AssistantMessage {
                step: StepId::new(0, 0),
                content: if text.is_empty() {
                    vec![]
                } else {
                    vec![ContentBlock::text(text)]
                },
                calls,
                stop_reason: StopReason::ToolUse,
                source_deltas: vec![],
            },
        )))
    }

    fn call(id: &str, name: &str, args: serde_json::Value) -> ToolCallRef {
        ToolCallRef {
            id: ToolCallId::new(id),
            slot: 0,
            name: name.to_string(),
            args,
        }
    }

    fn result(id: &str, outcome: ToolOutcome) -> Event {
        event(EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
            call: ToolCallId::new(id),
            step: StepId::new(0, 0),
            slot: 0,
            outcome,
        })))
    }

    // Human user messages become "you" blocks; other origins become dim origin notes.
    #[test]
    fn user_messages_project_by_origin() {
        let mut chat = ChatLog::new();
        chat.push_event(&event(EventBody::Surface(SurfaceEvent::UserMessage(
            UserMessage {
                step: StepId::new(0, 0),
                slot: 0,
                origin: UserOrigin::Human,
                content: vec![ContentBlock::text("fix the failing test")],
            },
        ))));
        chat.push_event(&event(EventBody::Surface(SurfaceEvent::UserMessage(
            UserMessage {
                step: StepId::new(0, 0),
                slot: 1,
                origin: UserOrigin::ProjectInstructions,
                content: vec![ContentBlock::text("CLAUDE.md says…")],
            },
        ))));
        assert_eq!(
            chat.items(),
            &[
                ChatItem::User {
                    text: "fix the failing test".to_string(),
                    echo: EchoState::Confirmed,
                },
                ChatItem::OriginNote {
                    origin: UserOrigin::ProjectInstructions,
                    text: "CLAUDE.md says…".to_string()
                },
            ]
        );
    }

    // An assistant message with thinking + text + calls projects to one Assistant item and
    // one Running card per call, in declared order (spec §5 (v2)).
    #[test]
    fn assistant_message_projects_text_then_cards_in_declared_order() {
        let mut chat = ChatLog::new();
        chat.push_event(&event(EventBody::Surface(SurfaceEvent::AssistantMessage(
            AssistantMessage {
                step: StepId::new(0, 0),
                content: vec![
                    ContentBlock::Thinking {
                        text: "the test needs a fixture".to_string(),
                        signature: None,
                    },
                    ContentBlock::text("on it"),
                ],
                calls: vec![
                    call("t1", "bash", json!({"command": "cargo test"})),
                    call("t2", "read", json!({"path": "src/lib.rs"})),
                ],
                stop_reason: StopReason::ToolUse,
                source_deltas: vec![],
            },
        ))));
        assert_eq!(chat.len(), 3);
        assert_eq!(
            chat.items()[0],
            ChatItem::Assistant {
                thinking: "the test needs a fixture".to_string(),
                text: "on it".to_string()
            }
        );
        assert_eq!(
            chat.items()[1],
            ChatItem::Tool(ToolCard {
                call: ToolCallId::new("t1"),
                name: "bash".to_string(),
                summary: "cargo test".to_string(),
                state: ToolCardState::Running,
            })
        );
        assert_eq!(
            chat.items()[2],
            ChatItem::Tool(ToolCard {
                call: ToolCallId::new("t2"),
                name: "read".to_string(),
                summary: "src/lib.rs".to_string(),
                state: ToolCardState::Running,
            })
        );
    }

    // A call-only assistant message (no content) yields cards but no empty Assistant item.
    #[test]
    fn empty_assistant_content_yields_no_assistant_item() {
        let mut chat = ChatLog::new();
        chat.push_event(&assistant_with_calls(
            "",
            vec![call("t1", "bash", json!({"command": "ls"}))],
        ));
        assert_eq!(chat.len(), 1);
        assert!(matches!(chat.items()[0], ChatItem::Tool(_)));
    }

    // THE CARD UPDATE: a ToolResult resolves its card in place, matched by ToolCallId —
    // no new item is appended (spec §5 (v2)).
    #[test]
    fn tool_result_updates_the_card_in_place() {
        let mut chat = ChatLog::new();
        chat.push_event(&assistant_with_calls(
            "running tests",
            vec![
                call("t1", "bash", json!({"command": "cargo test"})),
                call("t2", "read", json!({"path": "a.rs"})),
            ],
        ));
        let len_before = chat.len();

        // Ok bash output: first ~3 lines previewed, the rest counted.
        chat.push_event(&result(
            "t1",
            ToolOutcome::Ok {
                content: vec![ContentBlock::text("line 1\nline 2\nline 3\nline 4\nline 5")],
            },
        ));
        assert_eq!(
            chat.len(),
            len_before,
            "resolved in place, nothing appended"
        );
        let ChatItem::Tool(card) = &chat.items()[1] else {
            panic!("card expected");
        };
        assert_eq!(
            card.state,
            ToolCardState::Ok {
                preview: vec![
                    "line 1".to_string(),
                    "line 2".to_string(),
                    "line 3".to_string(),
                    "… (+2 more lines)".to_string(),
                ]
            }
        );

        // Ok read output: the "N lines" digest (spec §5 (v2)).
        chat.push_event(&result(
            "t2",
            ToolOutcome::Ok {
                content: vec![ContentBlock::text("a\nb\nc\nd")],
            },
        ));
        let ChatItem::Tool(card) = &chat.items()[2] else {
            panic!("card expected");
        };
        assert_eq!(
            card.state,
            ToolCardState::Ok {
                preview: vec!["4 lines".to_string()]
            }
        );
    }

    // Failed and Synthetic outcomes resolve to their own card states.
    #[test]
    fn failed_and_synthetic_outcomes_resolve_their_cards() {
        let mut chat = ChatLog::new();
        chat.push_event(&assistant_with_calls(
            "",
            vec![
                call("t1", "bash", json!({"command": "rm -rf /"})),
                call("t2", "bash", json!({"command": "echo hi"})),
            ],
        ));
        chat.push_event(&result(
            "t1",
            ToolOutcome::Failed {
                class: ErrorClass::SandboxDenied,
                message: "denied by policy".to_string(),
            },
        ));
        chat.push_event(&result(
            "t2",
            ToolOutcome::Synthetic {
                reason: SyntheticReason::TruncatedBatch,
                message: "batch truncated after failure".to_string(),
            },
        ));
        let states: Vec<&ToolCardState> = chat
            .items()
            .iter()
            .filter_map(|i| match i {
                ChatItem::Tool(card) => Some(&card.state),
                _ => None,
            })
            .collect();
        assert_eq!(
            states,
            vec![
                &ToolCardState::Failed {
                    message: "denied by policy".to_string()
                },
                &ToolCardState::Skipped {
                    reason: SyntheticReason::TruncatedBatch,
                    message: "batch truncated after failure".to_string()
                },
            ]
        );
    }

    // A result whose call was never declared is surfaced, not dropped.
    #[test]
    fn undeclared_result_is_a_notice_not_a_drop() {
        let mut chat = ChatLog::new();
        chat.push_event(&result(
            "ghost",
            ToolOutcome::Ok {
                content: vec![ContentBlock::text("out")],
            },
        ));
        assert!(matches!(
            chat.last(),
            Some(ChatItem::Notice(t)) if t.contains("ghost")
        ));
    }

    // Journal hiding: bookkeeping events project to NOTHING; the shown exceptions project
    // to their one line each (spec §5 (v2)).
    #[test]
    fn journal_events_are_hidden_except_the_ruled_exceptions() {
        let mut chat = ChatLog::new();
        // The hidden kinds: turn/step bookkeeping, a completed turn end, a metric.
        for journal in [
            JournalEvent::TurnStarted {
                turn: TurnId(0),
                trigger: hephaestus_events::TurnTrigger::UserInput,
            },
            JournalEvent::StepStarted {
                step: StepId::new(0, 0),
            },
            JournalEvent::StepEnded {
                step: StepId::new(0, 0),
            },
            JournalEvent::TurnEnded {
                turn: TurnId(0),
                reason: TurnEndReason::Completed,
            },
            JournalEvent::Metric {
                sample: hephaestus_events::MetricSample::Latency {
                    phase: hephaestus_events::LatencyPhase::TurnTotal,
                    ms: 12,
                },
            },
        ] {
            chat.push_event(&event(EventBody::Journal(journal)));
        }
        assert!(chat.is_empty(), "bookkeeping is hidden: {:?}", chat.items());

        // The exceptions.
        let harness_error = HarnessError {
            class: ErrorClass::Overloaded,
            recovery: Recovery::Retry,
            message: "provider overloaded".to_string(),
            retry_after_ms: Some(500),
            source: ErrorSource::Provider {
                name: "anthropic".to_string(),
                status: Some(529),
            },
        };
        chat.push_event(&event(EventBody::Journal(JournalEvent::TurnEnded {
            turn: TurnId(3),
            reason: TurnEndReason::Aborted,
        })));
        chat.push_event(&event(EventBody::Journal(JournalEvent::ErrorOccurred {
            error: harness_error.clone(),
        })));
        chat.push_event(&event(EventBody::Journal(JournalEvent::RetryScheduled {
            attempt: 2,
            delay_ms: 500,
            error: harness_error.clone(),
        })));
        chat.push_event(&event(EventBody::Journal(JournalEvent::RequestFailed {
            step: StepId::new(0, 0),
            error: harness_error,
        })));
        assert_eq!(
            chat.items(),
            &[
                ChatItem::TurnNote {
                    turn: TurnId(3),
                    reason: TurnEndReason::Aborted
                },
                ChatItem::Warning("provider overloaded".to_string()),
                ChatItem::Warning("retry 2 in 500 ms — provider overloaded".to_string()),
                ChatItem::Warning("request failed: provider overloaded".to_string()),
            ]
        );
    }

    // Preamble → the "session started · N tools" line; Shadow → the compacted notice.
    #[test]
    fn preamble_and_shadow_project_to_their_notices() {
        let mut chat = ChatLog::new();
        chat.push_event(&event(EventBody::Surface(SurfaceEvent::Preamble(
            Preamble {
                system_prompt: SystemPrompt("you are hephaestus".to_string()),
                tools: vec![
                    ToolSchemaSnapshot {
                        name: "read".to_string(),
                        description: String::new(),
                        input_schema: json!({}),
                    },
                    ToolSchemaSnapshot {
                        name: "bash".to_string(),
                        description: String::new(),
                        input_schema: json!({}),
                    },
                ],
            },
        ))));
        chat.push_event(&event(EventBody::Surface(SurfaceEvent::Shadow(
            hephaestus_events::Shadow {
                op: hephaestus_events::ShadowOp::Supersede {
                    target: hephaestus_events::SurfaceKey::node(
                        StepId::new(0, 0),
                        hephaestus_events::Lane::Results,
                        0,
                    ),
                },
                replacement: hephaestus_events::ShadowReplacement::ToolResult {
                    content: vec![ContentBlock::text("(evicted)")],
                },
                cause: ShadowCause::Pruning { nodes_pruned: 4 },
            },
        ))));
        assert_eq!(
            chat.items(),
            &[
                ChatItem::SessionStart { tools: 2 },
                ChatItem::Compacted {
                    cause: ShadowCause::Pruning { nodes_pruned: 4 }
                },
            ]
        );
    }

    /// A canned human `UserMessage` surface event saying `text`.
    fn human_message(text: &str) -> Event {
        event(EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
            step: StepId::new(0, 0),
            slot: 0,
            origin: UserOrigin::Human,
            content: vec![ContentBlock::text(text)],
        })))
    }

    // LOCAL ECHO (spec §5.6 (v2)): the echo appears immediately as Pending; the arriving
    // event RECONCILES it in place — no duplicate item, stable ordering.
    #[test]
    fn pending_echo_is_confirmed_in_place_not_duplicated() {
        let mut chat = ChatLog::new();
        chat.push_pending_echo("run the tests");
        assert!(chat.has_pending_echoes());
        assert_eq!(
            chat.items(),
            &[ChatItem::User {
                text: "run the tests".to_string(),
                echo: EchoState::Pending,
            }]
        );

        chat.push_event(&human_message("run the tests"));
        assert_eq!(
            chat.items(),
            &[ChatItem::User {
                text: "run the tests".to_string(),
                echo: EchoState::Confirmed,
            }],
            "reconciled in place — one item, event-backed"
        );
        assert!(!chat.has_pending_echoes());
    }

    // The reconcile consumes the OLDEST matching echo; a mismatching event appends.
    #[test]
    fn reconcile_consumes_oldest_matching_echo_and_appends_on_mismatch() {
        let mut chat = ChatLog::new();
        chat.push_pending_echo("same text");
        chat.push_pending_echo("same text");
        chat.push_event(&human_message("same text"));
        assert_eq!(
            chat.items(),
            &[
                ChatItem::User {
                    text: "same text".to_string(),
                    echo: EchoState::Confirmed,
                },
                ChatItem::User {
                    text: "same text".to_string(),
                    echo: EchoState::Pending,
                },
            ],
            "the OLDEST matching echo confirmed first"
        );

        // A replayed message from history matches no echo text: appended, not eaten.
        chat.push_event(&human_message("older history line"));
        assert_eq!(chat.len(), 3);
        assert_eq!(
            chat.items()[2],
            ChatItem::User {
                text: "older history line".to_string(),
                echo: EchoState::Confirmed,
            }
        );
    }

    // Failure marking: oldest-only (the in-flight submit's echo), and all (ServerClosed).
    #[test]
    fn failing_echoes_marks_them_failed_without_dropping_them() {
        let mut chat = ChatLog::new();
        chat.push_pending_echo("first");
        chat.push_pending_echo("second");
        chat.fail_oldest_pending_echo();
        assert_eq!(
            chat.items()[0],
            ChatItem::User {
                text: "first".to_string(),
                echo: EchoState::Failed,
            }
        );
        chat.fail_all_pending_echoes();
        assert_eq!(
            chat.items()[1],
            ChatItem::User {
                text: "second".to_string(),
                echo: EchoState::Failed,
            }
        );
        assert!(!chat.has_pending_echoes());
        // A failed echo no longer reconciles: a later matching event appends fresh.
        chat.push_event(&human_message("second"));
        assert_eq!(chat.len(), 3);
    }

    // The args-summary table: bash → command, read/write/edit → path, else compact JSON
    // truncated to ~60 chars (spec §5 (v2)).
    #[test]
    fn args_summary_table() {
        assert_eq!(
            args_summary("bash", &json!({"command": "cargo test"})),
            "cargo test"
        );
        assert_eq!(
            args_summary("read", &json!({"path": "src/a.rs"})),
            "src/a.rs"
        );
        assert_eq!(
            args_summary("write", &json!({"path": "b.rs", "content": "x"})),
            "b.rs"
        );
        assert_eq!(args_summary("edit", &json!({"path": "c.rs"})), "c.rs");
        // Anything else: compact JSON.
        assert_eq!(
            args_summary("grep", &json!({"pattern": "foo"})),
            r#"{"pattern":"foo"}"#
        );
        // Truncation at the ~60-char budget, ellipsis appended.
        let long = "x".repeat(80);
        let summary = args_summary("bash", &json!({ "command": long }));
        assert_eq!(summary.chars().count(), SUMMARY_MAX_CHARS + 1);
        assert!(summary.ends_with('…'));
        // Empty args carry no summary.
        assert_eq!(args_summary("glob", &json!({})), "");
        // A bash call missing its command falls to the JSON arm, never panics.
        assert_eq!(args_summary("bash", &json!({"cmd": "x"})), r#"{"cmd":"x"}"#);
    }
}
