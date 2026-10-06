//! The chat projection — the v2 transcript model (spec tui-crate.md §5 (v2)).
//!
//! The wire log stays append-only and untouched (`transcript.rs` keeps it whole for the
//! `/wire` raw view); this module PROJECTS incoming events into the chat items a coding
//! assistant's transcript shows: user blocks, assistant text, tool-call cards, and the few
//! journal facts worth a line (a non-completed turn, a harness error). Everything else the
//! journal logs is bookkeeping and stays hidden from the chat view — the same move
//! `ContextView` makes over the log, applied to presentation (spec §5 (v2)).
//!
//! Deliberate exceptions to append-only live here: a [`ToolCard`] updates **in place**
//! when its `ToolResult` arrives, matched by `ToolCallId`, and a [`ChatItem::Streaming`]
//! item GROWS in place as `StreamDelta` journal events arrive (server spec §6.4.2 flushes
//! them at append-commit time, mid-generation) and is replaced in place by its step's
//! `AssistantMessage`. That is presentation state, not log state — the log the projection
//! reads is still append-only, exactly as a projection's `Shadow` handling is
//! (spec §5.6 (v2)). Both lookups are reverse `Vec` scans, never a `HashMap` (workspace
//! invariant: no `HashMap` anywhere order can reach output).

use hephaestus_events::{
    ContentBlock, Delta, Event, EventBody, JournalEvent, PermissionMode, ShadowCause, StepId,
    SurfaceEvent, SyntheticReason, ToolCallId, TurnEndReason, TurnId, UserOrigin,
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
/// The server flushes a turn's `stream/event`s live, one at a time, at append-commit time
/// (server spec §6.4.2) — cards resolve exactly when their own `ToolResult` streams in, no
/// sooner, whether or not `Response::TurnSubmitted` has already answered (it answers at
/// acceptance now, before any card can resolve — concurrent-turns-plan.md Task 12, tui-crate.md
/// §15). The `Running` state renders for however long that takes, live or during the
/// subscribe replay's interleaving alike.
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

/// One image attached to a chat item — mime and pixel dimensions, never the bytes. `events`
/// never puts bytes in `ChatItem` any more than it puts them in `ContentBlock::Image` itself
/// (§2.7's `hash` field is dropped here on purpose): the chat view renders an inert
/// `"[image WxH mime]"` placeholder and the `Blobs` gate means this client never calls
/// `blob/get` to fetch anything more (spec §5.3, Task 19). Carried alongside `text` on
/// `ChatItem::User`/`Assistant` so an image-only message has something to render instead of an
/// empty bubble (protocol-amendments-gui.md §2.7's silent-break list).
#[derive(Clone, PartialEq, Debug)]
pub struct ChatImage {
    /// The media type, e.g. `"image/png"`.
    pub mime: String,
    /// Pixel width.
    pub width: u32,
    /// Pixel height.
    pub height: u32,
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
        /// Any `ContentBlock::Image`s the message carried (Task 19). Always empty for a
        /// locally-echoed item — v1's composer cannot attach one — and filled in once the
        /// confirming event arrives, if it carried any.
        images: Vec<ChatImage>,
    },
    /// A non-human `UserMessage` (steer / follow-up / project instructions / synthetic) —
    /// a dim one-liner labeled by origin (spec §5 (v2)).
    OriginNote {
        /// Where the injected message came from.
        origin: UserOrigin,
        /// Its text content, joined (rendered as one truncated line).
        text: String,
        /// Any `ContentBlock::Image`s the message carried (review-4 F6). Without this field
        /// an image-only `FollowUp`/`ProjectInstructions`/`Synthetic` message rendered its
        /// label with nothing after it — the origin note's own silent-break case, the same
        /// gap `User`/`Assistant` were already given `images` to close (Task 19).
        images: Vec<ChatImage>,
    },
    /// Assistant output: thinking rendered dim/italic before the text (spec §5 (v2)).
    Assistant {
        /// Joined `ContentBlock::Thinking` text ("" when none).
        thinking: String,
        /// Joined `ContentBlock::Text` text ("" when none).
        text: String,
        /// Any `ContentBlock::Image`s the message carried (Task 19). Unreachable from a
        /// well-behaved v1 provider (Ruling B1: an assistant never emits `Image`), but the
        /// field exists so a malformed or imported log still renders something rather than
        /// an empty bubble.
        images: Vec<ChatImage>,
    },
    /// An assistant response STILL STREAMING (spec §5.6 (v2): the chat projection is
    /// presentation state, deterministically rebuildable from the stream — so an item may
    /// grow in place as `StreamDelta` journal events arrive, exactly as a tool card
    /// resolves in place). Created by the step's first delta (or pre-created empty by
    /// `RequestStarted`, rendering as the "thinking…" shimmer) and REPLACED in place by the
    /// step's `AssistantMessage` surface event — the deltas and the final message carry the
    /// same content (server spec §6.4.2's append-commit flush), so the swap is seamless and
    /// replay-from-0 folds to the identical final `ChatLog`.
    Streaming {
        /// The step whose model request is streaming — the delta-to-item match key.
        step: StepId,
        /// Accumulated `Delta::Thinking` text so far.
        thinking: String,
        /// Accumulated `Delta::Text` text so far.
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
    /// A `CompactionStarted` journal event with no matching `CompactionCompleted`/
    /// `CompactionRejected` yet (compaction.md §9.1 item 3, compaction-plan.md Task 13): an
    /// honest in-progress state — no lying spinner, mirrored from
    /// `web/src/projection/chat.ts`'s identical `"compacting"` kind (t3code's own ruling,
    /// reported there as UI state `waiting`). Cleared by [`ChatLog::remove_compacting`] the
    /// moment either terminator arrives; the underlying `Shadow`(s) a successful pass
    /// appended already landed their own `Compacted` item(s) by then (compaction.md §5.2's
    /// bracket order: `CompactionStarted` -> `Shadow`(s) -> `CompactionCompleted`), so this
    /// placeholder carries no data to hand off.
    Compacting,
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
    /// A session's permission mode changed — `Shift+Tab`'s own outcome, or another client's
    /// (permission-modes.md §12.1's web row, ported: "a thing the human did", shown rather
    /// than hidden, the same reasoning that keeps the approval prompt and the interrupt
    /// visible). `pending` mirrors the event's own field: a change requested mid-turn is
    /// logged now and takes effect at the next turn (permission-modes.md §7.1), so this item
    /// renders the "next turn" qualifier instead of implying it is already in force. The
    /// mid-turn pair — the `pending: true` request and the turn-start `pending: false` that
    /// makes it live — is ONE item, updated in place ([`ChatLog::push_event`]'s
    /// `mode_pending_index`), the same collapse permission-modes.md §12.1 rules for the web
    /// journal row.
    ModeChanged {
        /// The mode in force before this change.
        from: PermissionMode,
        /// The mode requested.
        to: PermissionMode,
        /// Whether the change is still outstanding.
        pending: bool,
    },
}

/// The chat view's item list. Append-mostly: the in-place mutations are
/// [`ChatLog::push_event`]'s tool-card resolution (see the module doc), the local-echo
/// reconciliation ([`EchoState`]), and the streaming item's growth and in-place
/// resolution ([`ChatItem::Streaming`]) — all presentation state over an untouched log
/// (spec §5.6 (v2)). Items are never reordered; the ONE removal is a [`ChatItem::Streaming`]
/// item whose request failed or whose `AssistantMessage` carried no content
/// ([`ChatLog::remove_streaming`]), which fixes up the pending-echo indices it shifts.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct ChatLog {
    items: Vec<ChatItem>,
    /// Indices of `User` items still in [`EchoState::Pending`], oldest first — a `Vec`,
    /// never a `HashMap` (workspace invariant), and per-session by construction: a session
    /// switch installs a fresh `ChatLog` (`App::set_session`), so a replay-from-0 can
    /// never be eaten by another session's stale echoes.
    pending_echoes: Vec<usize>,
    /// Whether a `CompactionStarted` … `CompactionCompleted`/`CompactionRejected` bracket is
    /// currently open (defect fix, 2026-09-02, compaction.md §5.2's bracket invariant carried
    /// into the projection). While `true`, every `Shadow` whose cause is `Pruning` or `Summary`
    /// folds into the ONE `Compacted` item this pass is building (`open_compacted_index`)
    /// instead of pushing a new item per shadow — a prune pass that supersedes nine tool
    /// outputs must render ONE row, not nine identical ones, since every `Shadow` in the batch
    /// carries the SAME batch-total `nodes_pruned` (`ShadowCause::Pruning`'s own doc). Set
    /// `true` by `CompactionStarted`, `false` by `CompactionCompleted`/`CompactionRejected` —
    /// mirrors `web/src/projection/chat.ts`'s `compactionPassOpen`.
    compaction_pass_open: bool,
    /// Index into `items` of the currently-forming `Compacted` item for the open pass, `None`
    /// before the pass's first foldable `Shadow` (or when no pass is open). Reset to `None` on
    /// every bracket open/close so a stale index is never read across passes — mirrors
    /// `web/src/projection/chat.ts`'s `openCompactedIndex`.
    open_compacted_index: Option<usize>,
    /// Index into `items` of an open (`pending: true`) `ChatItem::ModeChanged`, `None` when
    /// none is outstanding (permission-modes.md §12.1: "the pending pair collapsed to one
    /// row"). Set by the request-time `pending: true` event, overwritten in place by a LATER
    /// `pending: true` event for the same open row (Ruling P9a's mid-turn cancellation — a
    /// second request before the first took effect updates the same row rather than adding
    /// one), and cleared by the turn-start `pending: false` event that resolves it.
    mode_pending_index: Option<usize>,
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
            images: Vec::new(),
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

    /// Mark the oldest pending echo whose text is exactly `text` [`EchoState::Failed`],
    /// returning whether one was found.
    ///
    /// Matched BY TEXT, the same discipline as [`ChatLog::confirm_or_push_user`], because
    /// the caller — a refused `turn/steer` (server-crate.md §6.4.5b) — knows which line it
    /// sent but not where its echo sits: a steer's echo is never the oldest pending one
    /// (the running turn's own submit is older), so "oldest" would fail the wrong line.
    pub fn fail_pending_echo_matching(&mut self, text: &str) -> bool {
        let found = self.pending_echoes.iter().position(
            |&index| matches!(&self.items[index], ChatItem::User { text: t, .. } if t == text),
        );
        match found {
            Some(position) => {
                let index = self.pending_echoes.remove(position);
                if let ChatItem::User { echo, .. } = &mut self.items[index] {
                    *echo = EchoState::Failed;
                }
                true
            }
            None => false,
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
    fn confirm_or_push_user(&mut self, text: String, images: Vec<ChatImage>) {
        let matched = self.pending_echoes.iter().position(|&index| {
            matches!(&self.items[index], ChatItem::User { text: t, echo: EchoState::Pending, .. } if *t == text)
        });
        match matched {
            Some(position) => {
                let index = self.pending_echoes.remove(position);
                self.items[index] = ChatItem::User {
                    text,
                    echo: EchoState::Confirmed,
                    images,
                };
            }
            None => self.push(ChatItem::User {
                text,
                echo: EchoState::Confirmed,
                images,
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
                        //
                        // `Steer` joins `Human` as of 2026-08-22: a mid-turn steer is the
                        // human's own typed line (server-crate.md §6.4.5b — the client
                        // sends `turn/steer`, `core` drains it as
                        // `UserMessage { origin: Steer }`), so it reconciles against the
                        // echo the composer already put on screen and renders as what it
                        // is — the user's message — rather than as a dim origin note about
                        // a mechanism. An unmatched one (a replay, another client) appends
                        // normally, exactly like an unmatched `Human`.
                        UserOrigin::Human | UserOrigin::Steer => {
                            self.confirm_or_push_user(text, images_of(&m.content))
                        }
                        origin => self.push(ChatItem::OriginNote {
                            origin,
                            text,
                            images: images_of(&m.content),
                        }),
                    }
                }
                SurfaceEvent::AssistantMessage(m) => {
                    let thinking = thinking_of(&m.content);
                    let text = text_of(&m.content);
                    let images = images_of(&m.content);
                    // RESOLVE the step's streaming item (spec §5.6 (v2)): the deltas and
                    // the final message carry the same content (server spec §6.4.2), so
                    // replacing in place is visually seamless — and replay-from-0 (which
                    // folds the same deltas then the same message) lands on the identical
                    // final ChatLog as live arrival.
                    let streaming = self.find_streaming(m.step);
                    // An image-only message must still yield an item, not an empty bubble
                    // (protocol-amendments-gui.md §2.7's silent-break list) — unreachable from
                    // a well-behaved provider (Ruling B1) but structurally possible from an
                    // imported or hand-edited log.
                    if !thinking.is_empty() || !text.is_empty() || !images.is_empty() {
                        let item = ChatItem::Assistant {
                            thinking,
                            text,
                            images,
                        };
                        match streaming {
                            Some(index) => self.items[index] = item,
                            None => self.push(item),
                        }
                    } else if streaming.is_some() {
                        // A call-only message never yields an empty Assistant item
                        // (existing rule); a leftover streaming item (a bare shimmer, or
                        // ignored ToolArgs deltas) would render as a stuck cursor.
                        self.remove_streaming(m.step);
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
                // Defect fix, 2026-09-02 (compaction.md §5.2's bracket invariant): a compaction
                // pass that supersedes N tool outputs appends N `Shadow` events, each carrying
                // the SAME batch-total `nodes_pruned` (`ShadowCause::Pruning`'s own doc) —
                // pushing one item per shadow rendered N identical "context compacted" rows for
                // what a person experiences as ONE pass. While a bracket is open
                // (`compaction_pass_open`), a `Pruning`/`Summary` shadow folds into the ONE
                // `Compacted` item already open for this pass instead of pushing a new one — the
                // first such shadow creates it (`push`, then remember its index), every later
                // one in the SAME pass overwrites it in place with the freshest cause (identical
                // in practice for `Pruning`, since every shadow in the batch already carries the
                // same total; a real update for `Summary`, whose one shadow is also its last). A
                // `Shadow` with no open pass — a historical log replayed with no bracket in view
                // — and `ShadowCause::OversizedOutput` (mid-turn eviction, unrelated to
                // compaction, never brackets one) both keep the old one-item-per-shadow
                // behavior, untouched. Mirrors `web/src/projection/chat.ts`'s identical `shadow`
                // arm.
                SurfaceEvent::Shadow(s) => {
                    let cause = s.cause.clone();
                    let foldable = matches!(
                        cause,
                        ShadowCause::Pruning { .. } | ShadowCause::Summary { .. }
                    );
                    if self.compaction_pass_open && foldable {
                        let open_item_is_compacted = self.open_compacted_index.is_some_and(|i| {
                            matches!(self.items.get(i), Some(ChatItem::Compacted { .. }))
                        });
                        if open_item_is_compacted {
                            let index = self
                                .open_compacted_index
                                .expect("checked is_some_and above");
                            self.items[index] = ChatItem::Compacted { cause };
                        } else {
                            self.push(ChatItem::Compacted { cause });
                            self.open_compacted_index = Some(self.items.len() - 1);
                        }
                    } else {
                        self.push(ChatItem::Compacted { cause });
                    }
                }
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
                // Review-4 F7: `RecoveryApplied` used to fold silently into bookkeeping (the
                // `_ => {}` arm below) — the ONLY client-visible surface for `core`'s recovery
                // ladder, including a dropped-thinking recovery, was `RecoveryApplied`'s own
                // `detail` string, and no client rendered it. Reusing `ChatItem::Warning` — the
                // same item `ErrorOccurred`/`RetryScheduled` above already use — makes ANY
                // fold-in visible as a one-line subdued notice instead of vanishing.
                JournalEvent::RecoveryApplied { detail, .. } => {
                    self.push(ChatItem::Warning(format!("recovery: {detail}")));
                }
                // STREAMING (spec §5.6 (v2) + server spec §6.4.2): the server flushes
                // every event at append-commit time, so StreamDelta journal events arrive
                // AS THE MODEL GENERATES — the one journal kind the chat view shows as
                // content rather than hiding as bookkeeping. Each delta grows the step's
                // streaming item in place; `ToolArgs` fragments stay hidden (the tool card
                // appears when the `AssistantMessage` declares its calls).
                JournalEvent::StreamDelta { step, delta, .. } => match delta {
                    Delta::Text { text } => self.append_delta(*step, "", text),
                    Delta::Thinking { text } => self.append_delta(*step, text, ""),
                    Delta::ToolArgs { .. } => {}
                },
                // A request opening before any delta pre-creates the step's streaming item
                // empty — rendered as the "thinking…" shimmer line (spec §5.6 (v2)).
                JournalEvent::RequestStarted { step, .. } => {
                    if self.find_streaming(*step).is_none() {
                        self.push(ChatItem::Streaming {
                            step: *step,
                            thinking: String::new(),
                            text: String::new(),
                        });
                    }
                }
                JournalEvent::RequestFailed { step, error } => {
                    // The failed request's streaming item goes away whole — a retry
                    // re-streams the response from its beginning, so keeping the partial
                    // text would double it (spec §5.6 (v2)); the warning below is what
                    // remains on screen.
                    self.remove_streaming(*step);
                    self.push(ChatItem::Warning(format!(
                        "request failed: {}",
                        error.message
                    )));
                }
                // compaction-plan.md Task 13 (compaction.md §9.1 item 3): the bracket's
                // OPENER pushes the "compacting" placeholder — derived from events already
                // on the wire, zero protocol cost — mirroring
                // `web/src/projection/chat.ts`'s identical `compaction_started` arm. At
                // most one is ever outstanding ([`ChatLog::find_compacting`]'s own doc).
                JournalEvent::CompactionStarted { .. } => {
                    // Opens the fold bracket (defect fix, 2026-09-02): every foldable `Shadow`
                    // this pass appends will land in ONE `Compacted` item, built fresh starting
                    // from `None` here.
                    self.compaction_pass_open = true;
                    self.open_compacted_index = None;
                    self.push(ChatItem::Compacting);
                }
                // The `Shadow`(s) this pass appended already landed their own `Compacted`
                // item(s) via the `SurfaceEvent::Shadow` arm above — compaction.md §5.2's
                // bracket order is `CompactionStarted` -> `Shadow`(s) ->
                // `CompactionCompleted` (this event names the LAST one) — so this arm's
                // only job is clearing the placeholder.
                JournalEvent::CompactionCompleted { .. } => {
                    // Closes the fold bracket (defect fix, 2026-09-02): the pass's `Compacted`
                    // item(s) — exactly one per foldable cause it produced — are already on
                    // screen; this only clears the "compacting" placeholder and stops folding
                    // into that item.
                    self.compaction_pass_open = false;
                    self.open_compacted_index = None;
                    self.remove_compacting();
                }
                // Audit-before-accept rejected the summary (compaction.md §4.6/Global
                // Constraint 17): the "compacting" row clears to a REASON, never to
                // nothing — the same honesty `web/src/projection/chat.ts`'s
                // `compaction_rejected` arm applies, and `ErrorOccurred`/`RetryScheduled`/
                // `RequestFailed` above already apply to harness errors.
                JournalEvent::CompactionRejected { reason } => {
                    // Closes the fold bracket, same as `CompactionCompleted` above (defect fix,
                    // 2026-09-02) — a rejected pass may still have folded prior shadows into one
                    // item (e.g. tier 1 pruned before tier 2's summary was rejected); that item
                    // is left as is.
                    self.compaction_pass_open = false;
                    self.open_compacted_index = None;
                    self.remove_compacting();
                    self.push(ChatItem::Warning(format!("compaction rejected: {reason}")));
                }
                // A thing the human did, shown rather than hidden (permission-modes.md
                // §12.1's web ruling, ported): collapse the mid-turn pending pair into ONE
                // item, mirroring the `Compacted`/`Compacting` fold above rather than the
                // plain one-event-one-item default most journal rows get.
                JournalEvent::PermissionModeChanged { from, to, pending } => {
                    let item = ChatItem::ModeChanged {
                        from: *from,
                        to: *to,
                        pending: *pending,
                    };
                    match self.mode_pending_index {
                        Some(index) => self.items[index] = item,
                        None => {
                            self.push(item);
                            if *pending {
                                self.mode_pending_index = Some(self.items.len() - 1);
                            }
                        }
                    }
                    if !*pending {
                        self.mode_pending_index = None;
                    }
                }
                // Everything else the journal logs — turn/step bookkeeping, dispatch
                // timing, metrics (accumulated by the app layer into the status bar),
                // completed turn ends — is HIDDEN from the chat view by ruling
                // (spec §5 (v2)); it stays reachable whole through `/wire` and `/log`.
                _ => {}
            },
        }
    }

    /// The index of `step`'s streaming item, if one exists — a reverse `Vec` scan, exactly
    /// like the tool-card lookup (no `HashMap`, workspace invariant). Reverse because the
    /// live step's item is always nearest the tail.
    fn find_streaming(&self, step: StepId) -> Option<usize> {
        self.items
            .iter()
            .rposition(|item| matches!(item, ChatItem::Streaming { step: s, .. } if *s == step))
    }

    /// Append one delta's fragments to `step`'s streaming item, creating the item at the
    /// tail on the step's first delta (spec §5.6 (v2): in-place growth is presentation
    /// state, same as a tool card resolving).
    fn append_delta(&mut self, step: StepId, thinking_fragment: &str, text_fragment: &str) {
        let index = match self.find_streaming(step) {
            Some(index) => index,
            None => {
                self.push(ChatItem::Streaming {
                    step,
                    thinking: String::new(),
                    text: String::new(),
                });
                self.items.len() - 1
            }
        };
        if let ChatItem::Streaming { thinking, text, .. } = &mut self.items[index] {
            thinking.push_str(thinking_fragment);
            text.push_str(text_fragment);
        }
    }

    /// Remove `step`'s streaming item, if any — the ONE removal the chat log performs
    /// (see the struct doc): a failed request's partial response, or a bare item whose
    /// `AssistantMessage` carried no content. Pending-echo indices past the removed slot
    /// shift down by one and are fixed up here, so the echo bookkeeping stays valid.
    fn remove_streaming(&mut self, step: StepId) {
        if let Some(index) = self.find_streaming(step) {
            self.items.remove(index);
            for echo_index in &mut self.pending_echoes {
                if *echo_index > index {
                    *echo_index -= 1;
                }
            }
        }
    }

    /// The index of the outstanding [`ChatItem::Compacting`] item, if one exists — a reverse
    /// `Vec` scan, mirroring [`ChatLog::find_streaming`] (no `HashMap`, workspace
    /// invariant). At most one is ever outstanding: `core::compaction` runs on the single
    /// dispatch thread (compaction.md §4.7), so a session never has two passes in flight to
    /// conflate — the identical reasoning `web/src/projection/chat.ts`'s `findCompacting`
    /// states.
    fn find_compacting(&self) -> Option<usize> {
        self.items
            .iter()
            .rposition(|item| matches!(item, ChatItem::Compacting))
    }

    /// Removes the outstanding [`ChatItem::Compacting`] item, if any — `CompactionCompleted`'s
    /// and `CompactionRejected`'s shared cleanup (compaction.md §9.1 item 3), mirroring
    /// [`ChatLog::remove_streaming`]'s own pending-echo index-shift fix (mirrored in turn
    /// from `web/src/projection/chat.ts`'s `removeCompacting`). A no-op if nothing is
    /// outstanding — unreachable in practice (a terminator implies a starter), but defensive
    /// rather than a panic for a directly-dispatched event out of order.
    fn remove_compacting(&mut self) {
        if let Some(index) = self.find_compacting() {
            self.items.remove(index);
            for echo_index in &mut self.pending_echoes {
                if *echo_index > index {
                    *echo_index -= 1;
                }
            }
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

/// Joined `ContentBlock::Text` text; thinking and image blocks are excluded (they render
/// separately — thinking via `thinking_of`, images via `images_of` below, Task 19).
fn text_of(blocks: &[ContentBlock]) -> String {
    blocks
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text { text } => Some(text.as_str()),
            ContentBlock::Thinking { .. } | ContentBlock::Image { .. } => None,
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
            ContentBlock::Text { .. } | ContentBlock::Image { .. } => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Every `ContentBlock::Image` in `blocks`, in encounter order — `ChatItem`'s own affordance
/// (Task 19, protocol-amendments-gui.md §2.7's silent-break list), so `text_of` returning ""
/// no longer means the item has nothing to show. The hash is dropped here on purpose: this
/// client never calls `blob/get` (spec §5.3's `Blobs` gate), so nothing downstream of this
/// function needs it.
fn images_of(blocks: &[ContentBlock]) -> Vec<ChatImage> {
    blocks
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Image {
                mime,
                width,
                height,
                ..
            } => Some(ChatImage {
                mime: mime.clone(),
                width: *width,
                height: *height,
            }),
            ContentBlock::Text { .. } | ContentBlock::Thinking { .. } => None,
        })
        .collect()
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
/// `read`/`write`/`edit` → their `path`, `webfetch` → its `url` (webfetch.md §9.3), `websearch` →
/// its `query` (docs/design/websearch.md), `ask_user` → its first question
/// ([`ask_user_summary`]), anything else → compact JSON truncated to [`SUMMARY_MAX_CHARS`].
/// Matching is on the tool NAME because the args are opaque JSON — the one place in the crate
/// where a string, not a type, selects behavior; an unknown name falls to the JSON arm, never to
/// a panic.
pub fn args_summary(name: &str, args: &serde_json::Value) -> String {
    if name == "ask_user"
        && let Some(summary) = ask_user_summary(args)
    {
        return truncate_summary(&summary);
    }
    let picked = match name {
        "bash" => args.get("command").and_then(|v| v.as_str()),
        "read" | "write" | "edit" => args.get("path").and_then(|v| v.as_str()),
        "webfetch" => args.get("url").and_then(|v| v.as_str()),
        "websearch" => args.get("query").and_then(|v| v.as_str()),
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

/// What an `ask_user` card says (docs/design/ask-user.md): the first question's text, or
/// `N questions: ` and then that text when the call asks several. The question is the model's
/// prose and may hold line breaks; every run of whitespace becomes one space (the tool's own
/// `render_call` flattens the same way), so the line is one line without `truncate_summary`'s `⏎`
/// — a character the web card flags as non-ASCII, as it does the `…` that cutting the generic
/// JSON arm always appended to this tool's calls. `None` — so the caller falls to the JSON arm —
/// when `questions` is not a list, is empty, or its first entry has no question text.
fn ask_user_summary(args: &serde_json::Value) -> Option<String> {
    let questions = args.get("questions")?.as_array()?;
    let first = questions.first()?.get("question")?.as_str()?;
    let first = first.split_whitespace().collect::<Vec<_>>().join(" ");
    if first.is_empty() {
        return None;
    }
    Some(if questions.len() > 1 {
        format!("{} questions: {first}", questions.len())
    } else {
        first
    })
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
        AssistantMessage, BlobHash, CompactionStrategy, ErrorClass, ErrorSource, HarnessError,
        Preamble, Recovery, Seq, SessionId, StepId, StopReason, SurfaceRange, SystemPrompt,
        Timestamp, ToolCallRef, ToolOutcome, ToolResult, ToolSchemaSnapshot, UserMessage,
    };
    use serde_json::json;

    // --- ContentBlock::Image, spec §2.7 rows 10 and 11 -------------------------------

    /// Spec §2.7 rows 10-11: an image contributes no text to either projection. Documents the
    /// "also changed, without a compile error to force it" cost named in this task's report —
    /// `ChatItem::{User,Assistant}` still carry only `String`s, so an image-only message
    /// renders as an empty bubble until Task 19 gives it an affordance.
    #[test]
    fn text_of_and_thinking_of_ignore_an_image() {
        let image = ContentBlock::Image {
            hash: BlobHash::new("deadbeef"),
            mime: "image/png".to_string(),
            width: 10,
            height: 10,
        };
        let mixed = vec![
            ContentBlock::Text {
                text: "kept".to_string(),
            },
            ContentBlock::Thinking {
                text: "also kept".to_string(),
                signature: None,
            },
            image.clone(),
        ];
        assert_eq!(text_of(&mixed), "kept");
        assert_eq!(thinking_of(&mixed), "also kept");
        assert_eq!(text_of(std::slice::from_ref(&image)), "");
        assert_eq!(thinking_of(&[image]), "");
    }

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
                    images: Vec::new(),
                },
                ChatItem::OriginNote {
                    origin: UserOrigin::ProjectInstructions,
                    text: "CLAUDE.md says…".to_string(),
                    images: Vec::new(),
                },
            ]
        );
    }

    /// Review-4 F6: an image-only `FollowUp`/`ProjectInstructions`/`Synthetic` message used
    /// to render `· follow_up: ` with nothing after the colon — `OriginNote` had no `images`
    /// field at all, so `images_of`'s result was simply discarded. `OriginNote` now carries
    /// `images` exactly like `User`/`Assistant` do (Task 19), so an image-only follow-up
    /// still shows something.
    #[test]
    fn image_only_follow_up_projects_an_origin_note_carrying_the_image() {
        let mut chat = ChatLog::new();
        chat.push_event(&event(EventBody::Surface(SurfaceEvent::UserMessage(
            UserMessage {
                step: StepId::new(0, 0),
                slot: 0,
                origin: UserOrigin::FollowUp,
                content: vec![ContentBlock::Image {
                    hash: BlobHash::new("deadbeef"),
                    mime: "image/png".to_string(),
                    width: 800,
                    height: 600,
                }],
            },
        ))));
        assert_eq!(
            chat.items(),
            &[ChatItem::OriginNote {
                origin: UserOrigin::FollowUp,
                text: String::new(),
                images: vec![ChatImage {
                    mime: "image/png".to_string(),
                    width: 800,
                    height: 600,
                }],
            }],
            "an image-only follow-up must carry its image, not render nothing: {:?}",
            chat.items()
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
                text: "on it".to_string(),
                images: Vec::new(),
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

    /// Review-4 F7: `JournalEvent::RecoveryApplied` used to fold silently into the "everything
    /// else is bookkeeping" catch-all — no client rendered it, so `core`'s recovery ladder
    /// (including a dropped-thinking recovery) had no user-visible surface at all, despite
    /// providers-crate.md §4.4 saying it is "worth an alert". This test is that surface: a
    /// `RecoveryApplied` event must now project to a one-line `ChatItem::Warning`, the same
    /// item `ErrorOccurred`/`RetryScheduled` already use above — the §4.4 sentence has
    /// somewhere to point since this fix.
    #[test]
    fn recovery_applied_is_not_silent() {
        let mut chat = ChatLog::new();
        chat.push_event(&event(EventBody::Journal(JournalEvent::RecoveryApplied {
            recovery: Recovery::Rotate,
            detail: "switched provider".to_string(),
        })));
        assert_eq!(
            chat.items(),
            &[ChatItem::Warning("recovery: switched provider".to_string())],
            "RecoveryApplied must not be silent: {:?}",
            chat.items()
        );
    }

    // compaction-plan.md Task 13 (compaction.md §9.1 item 3): `CompactionStarted` opens the
    // "compacting" placeholder, and `CompactionCompleted` clears it with nothing else pushed
    // — the underlying `Shadow` lands its own `Compacted` item separately, via the
    // `SurfaceEvent::Shadow` arm (see `preamble_and_shadow_project_to_their_notices` below).
    #[test]
    fn compaction_started_then_completed_opens_and_clears_the_placeholder() {
        let mut chat = ChatLog::new();
        chat.push_event(&event(EventBody::Journal(
            JournalEvent::CompactionStarted {
                range: SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 2)).unwrap(),
                strategy: CompactionStrategy::Prune,
            },
        )));
        assert_eq!(chat.items(), &[ChatItem::Compacting], "{:?}", chat.items());

        chat.push_event(&event(EventBody::Journal(
            JournalEvent::CompactionCompleted { shadow: Seq(5) },
        )));
        assert!(
            chat.is_empty(),
            "CompactionCompleted clears the placeholder and pushes nothing itself: {:?}",
            chat.items()
        );
    }

    // A rejected pass clears the placeholder to a REASON, never to nothing (compaction.md
    // §4.6/Global Constraint 17's honesty rule, applied to the transcript).
    #[test]
    fn compaction_rejected_clears_the_placeholder_and_warns_with_the_reason() {
        let mut chat = ChatLog::new();
        chat.push_event(&event(EventBody::Journal(
            JournalEvent::CompactionStarted {
                range: SurfaceRange::new(StepId::new(0, 0), StepId::new(2, 4)).unwrap(),
                strategy: CompactionStrategy::Summarize,
            },
        )));
        chat.push_event(&event(EventBody::Journal(
            JournalEvent::CompactionRejected {
                reason: "summary shorter than 10% of the range it replaces".to_string(),
            },
        )));
        assert_eq!(
            chat.items(),
            &[ChatItem::Warning(
                "compaction rejected: summary shorter than 10% of the range it replaces"
                    .to_string()
            )],
            "{:?}",
            chat.items()
        );
    }

    // `remove_compacting`'s own index-shift fix (mirroring `remove_streaming`'s, and
    // `web/src/projection/chat.ts`'s `removeCompacting`): a pending echo AFTER the removed
    // placeholder shifts down by one so it still names the right item.
    #[test]
    fn compaction_completed_shifts_pending_echo_indices_after_it() {
        let mut chat = ChatLog::new();
        chat.push_event(&event(EventBody::Journal(
            JournalEvent::CompactionStarted {
                range: SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 0)).unwrap(),
                strategy: CompactionStrategy::Prune,
            },
        )));
        chat.push_pending_echo("queued while compacting");
        assert_eq!(chat.pending_echoes, vec![1]);

        chat.push_event(&event(EventBody::Journal(
            JournalEvent::CompactionCompleted { shadow: Seq(1) },
        )));
        assert_eq!(
            chat.items(),
            &[ChatItem::User {
                text: "queued while compacting".to_string(),
                echo: EchoState::Pending,
                images: Vec::new(),
            }],
            "{:?}",
            chat.items()
        );
        assert_eq!(chat.pending_echoes, vec![0]);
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

    /// A `Shadow` surface event carrying `cause`, otherwise a minimal valid `Supersede`
    /// shape — the shape of the shadow is irrelevant to every grouping test below, only
    /// `cause` and bracket state matter.
    fn shadow_event(cause: ShadowCause) -> Event {
        event(EventBody::Surface(SurfaceEvent::Shadow(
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
                cause,
            },
        )))
    }

    fn compaction_started(strategy: CompactionStrategy) -> Event {
        event(EventBody::Journal(JournalEvent::CompactionStarted {
            range: SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 5)).unwrap(),
            strategy,
        }))
    }

    // ---------------------------------------------------------------------------------------
    // Defect fix, 2026-09-02 (compaction.md §5.2's bracket invariant): a compaction pass that
    // supersedes N tool outputs used to render N identical "context compacted" rows, one per
    // `Shadow` — a person must see ONE row per PASS.
    // ---------------------------------------------------------------------------------------

    /// A prune pass with three `Shadow` events (each carrying the SAME batch-total
    /// `nodes_pruned`, per `ShadowCause::Pruning`'s own doc) folds into exactly ONE
    /// `Compacted` item, carrying the batch total — not the number of shadows.
    #[test]
    fn a_prune_pass_with_three_shadows_folds_into_one_item_carrying_the_batch_total() {
        let mut chat = ChatLog::new();
        chat.push_event(&compaction_started(CompactionStrategy::Prune));
        for _ in 0..3 {
            chat.push_event(&shadow_event(ShadowCause::Pruning { nodes_pruned: 9 }));
        }
        chat.push_event(&event(EventBody::Journal(
            JournalEvent::CompactionCompleted { shadow: Seq(3) },
        )));
        assert_eq!(
            chat.items(),
            &[ChatItem::Compacted {
                cause: ShadowCause::Pruning { nodes_pruned: 9 }
            }],
            "three shadows in one pass must fold to one item: {:?}",
            chat.items()
        );
    }

    /// A summarize pass folds to one item carrying the token delta — the freshest cause an
    /// in-pass shadow supplied, even if (unusually) more than one arrived before the
    /// terminator.
    #[test]
    fn a_summarize_pass_folds_to_one_item_with_the_token_delta() {
        let mut chat = ChatLog::new();
        chat.push_event(&compaction_started(CompactionStrategy::Summarize));
        chat.push_event(&shadow_event(ShadowCause::Summary {
            model: "claude-x".to_string(),
            tokens_before: 1200,
            tokens_after: 400,
        }));
        chat.push_event(&event(EventBody::Journal(
            JournalEvent::CompactionCompleted { shadow: Seq(1) },
        )));
        assert_eq!(
            chat.items(),
            &[ChatItem::Compacted {
                cause: ShadowCause::Summary {
                    model: "claude-x".to_string(),
                    tokens_before: 1200,
                    tokens_after: 400,
                }
            }]
        );
    }

    /// Two consecutive passes yield two separate `Compacted` items, not one merged across
    /// both — the fold is scoped to ONE open bracket, reset at every `CompactionStarted`.
    #[test]
    fn two_consecutive_passes_yield_two_separate_items() {
        let mut chat = ChatLog::new();

        chat.push_event(&compaction_started(CompactionStrategy::Prune));
        chat.push_event(&shadow_event(ShadowCause::Pruning { nodes_pruned: 3 }));
        chat.push_event(&shadow_event(ShadowCause::Pruning { nodes_pruned: 3 }));
        chat.push_event(&event(EventBody::Journal(
            JournalEvent::CompactionCompleted { shadow: Seq(2) },
        )));

        chat.push_event(&compaction_started(CompactionStrategy::Prune));
        chat.push_event(&shadow_event(ShadowCause::Pruning { nodes_pruned: 5 }));
        chat.push_event(&event(EventBody::Journal(
            JournalEvent::CompactionCompleted { shadow: Seq(4) },
        )));

        assert_eq!(
            chat.items(),
            &[
                ChatItem::Compacted {
                    cause: ShadowCause::Pruning { nodes_pruned: 3 }
                },
                ChatItem::Compacted {
                    cause: ShadowCause::Pruning { nodes_pruned: 5 }
                },
            ],
            "{:?}",
            chat.items()
        );
    }

    /// `ShadowCause::OversizedOutput` (mid-turn eviction, unrelated to compaction) never
    /// brackets a pass, so a `Shadow` carrying it — even one arriving while a DIFFERENT
    /// pass's bracket happens to be open — is never folded: it keeps the old
    /// one-item-per-shadow behavior, untouched.
    #[test]
    fn an_oversized_output_shadow_outside_any_pass_is_unchanged() {
        let mut chat = ChatLog::new();
        chat.push_event(&shadow_event(ShadowCause::OversizedOutput {
            path: "/tmp/evicted.txt".to_string(),
            bytes: 5000,
            tokens: 900,
        }));
        chat.push_event(&shadow_event(ShadowCause::OversizedOutput {
            path: "/tmp/evicted2.txt".to_string(),
            bytes: 6000,
            tokens: 950,
        }));
        assert_eq!(
            chat.items(),
            &[
                ChatItem::Compacted {
                    cause: ShadowCause::OversizedOutput {
                        path: "/tmp/evicted.txt".to_string(),
                        bytes: 5000,
                        tokens: 900,
                    }
                },
                ChatItem::Compacted {
                    cause: ShadowCause::OversizedOutput {
                        path: "/tmp/evicted2.txt".to_string(),
                        bytes: 6000,
                        tokens: 950,
                    }
                },
            ],
            "two eviction shadows, no open pass -- two items, not folded: {:?}",
            chat.items()
        );

        // And an OversizedOutput shadow arriving WHILE a pass's bracket is open is still not
        // folded into that pass's own compacted item -- the fold is scoped to Pruning/Summary
        // causes only.
        let mut chat = ChatLog::new();
        chat.push_event(&compaction_started(CompactionStrategy::Prune));
        chat.push_event(&shadow_event(ShadowCause::Pruning { nodes_pruned: 2 }));
        chat.push_event(&shadow_event(ShadowCause::OversizedOutput {
            path: "/tmp/mid-pass.txt".to_string(),
            bytes: 100,
            tokens: 10,
        }));
        chat.push_event(&event(EventBody::Journal(
            JournalEvent::CompactionCompleted { shadow: Seq(2) },
        )));
        assert_eq!(
            chat.items(),
            &[
                ChatItem::Compacted {
                    cause: ShadowCause::Pruning { nodes_pruned: 2 }
                },
                ChatItem::Compacted {
                    cause: ShadowCause::OversizedOutput {
                        path: "/tmp/mid-pass.txt".to_string(),
                        bytes: 100,
                        tokens: 10,
                    }
                },
            ],
            "{:?}",
            chat.items()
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
                images: Vec::new(),
            }]
        );

        chat.push_event(&human_message("run the tests"));
        assert_eq!(
            chat.items(),
            &[ChatItem::User {
                text: "run the tests".to_string(),
                echo: EchoState::Confirmed,
                images: Vec::new(),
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
                    images: Vec::new(),
                },
                ChatItem::User {
                    text: "same text".to_string(),
                    echo: EchoState::Pending,
                    images: Vec::new(),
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
                images: Vec::new(),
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
                images: Vec::new(),
            }
        );
        chat.fail_all_pending_echoes();
        assert_eq!(
            chat.items()[1],
            ChatItem::User {
                text: "second".to_string(),
                echo: EchoState::Failed,
                images: Vec::new(),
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

    // `webfetch` → its `url` (webfetch.md §9.3, Task 16): the URL is the thing a human scans a
    // card for, so the card shows it, not `{"url":"…"}`. `bash`'s shape, and the same ~60-char
    // budget — the approval modal, not the card, is where the whole URL is shown
    // (`screens/approval.rs`).
    #[test]
    fn args_summary_shows_the_url_of_a_webfetch_call() {
        assert_eq!(
            args_summary("webfetch", &json!({"url": "https://example.com/docs"})),
            "https://example.com/docs"
        );
        // `max_bytes`, the schema's only other argument, can only LOWER the cap: it does not
        // change what the card says.
        assert_eq!(
            args_summary(
                "webfetch",
                &json!({"url": "https://example.com/docs", "max_bytes": 500}),
            ),
            "https://example.com/docs"
        );
        // Truncation at the ~60-char budget, ellipsis appended, like every other summary.
        let long = format!("https://example.com/{}", "a".repeat(80));
        let summary = args_summary("webfetch", &json!({ "url": long }));
        assert_eq!(summary.chars().count(), SUMMARY_MAX_CHARS + 1);
        assert!(summary.starts_with("https://example.com/aaa"), "{summary}");
        assert!(summary.ends_with('…'));
    }

    // A `webfetch` call whose `url` is missing, or not a string, falls to the JSON arm — never
    // a panic, never an invented URL (the `bash` precedent in `args_summary_table`). The card's
    // JSON is the COMPACT form `args_summary` has always used; the approval modal's fallback is
    // the pretty one (`argument_lines_webfetch_without_a_string_url_falls_back_to_pretty_json`).
    #[test]
    fn args_summary_webfetch_without_a_string_url_falls_back_to_json() {
        assert_eq!(
            args_summary("webfetch", &json!({"max_bytes": 500})),
            r#"{"max_bytes":500}"#
        );
        assert_eq!(args_summary("webfetch", &json!({"url": 7})), r#"{"url":7}"#);
        // Empty args carry no summary, as for every other tool.
        assert_eq!(args_summary("webfetch", &json!({})), "");
    }

    // `websearch` → its `query` (docs/design/websearch.md): the query is the thing a human scans a
    // card for, so the card shows it, not `{"query":"…"}`. `webfetch`'s shape and the same ~60-char
    // budget — the approval modal, not the card, is where the whole query is shown
    // (`screens/approval.rs`). The web client's `argsSummary` carries the identical arm.
    #[test]
    fn args_summary_shows_the_query_of_a_websearch_call() {
        assert_eq!(
            args_summary("websearch", &json!({"query": "rust ownership rules"})),
            "rust ownership rules"
        );
        // `max_results`, the schema's only other argument, changes how much comes back and not
        // what leaves: it does not change what the card says.
        assert_eq!(
            args_summary(
                "websearch",
                &json!({"query": "rust ownership rules", "max_results": 3}),
            ),
            "rust ownership rules"
        );
        // A multi-line query is flattened to one line, like every other summary.
        assert_eq!(
            args_summary("websearch", &json!({"query": "two\nlines"})),
            "two ⏎ lines"
        );
        // Truncation at the ~60-char budget, ellipsis appended.
        let long = "q".repeat(80);
        let summary = args_summary("websearch", &json!({ "query": long }));
        assert_eq!(summary.chars().count(), SUMMARY_MAX_CHARS + 1);
        assert!(summary.starts_with("qqq"), "{summary}");
        assert!(summary.ends_with('…'));
    }

    // A `websearch` call whose `query` is missing, or not a string, falls to the JSON arm — never
    // a panic, never an invented query (the `webfetch` precedent above).
    #[test]
    fn args_summary_websearch_without_a_string_query_falls_back_to_json() {
        assert_eq!(
            args_summary("websearch", &json!({"max_results": 3})),
            r#"{"max_results":3}"#
        );
        assert_eq!(
            args_summary("websearch", &json!({"query": 7})),
            r#"{"query":7}"#
        );
        // Empty args carry no summary, as for every other tool.
        assert_eq!(args_summary("websearch", &json!({})), "");
    }

    // Only `websearch` takes the query arm: another tool's `query` argument is just JSON.
    #[test]
    fn args_summary_only_websearch_takes_the_query_arm() {
        assert_eq!(
            args_summary("webfetch", &json!({"query": "rust"})),
            r#"{"query":"rust"}"#
        );
        assert_eq!(
            args_summary("grep", &json!({"query": "rust"})),
            r#"{"query":"rust"}"#
        );
    }

    // `ask_user` → its first question's text, `N questions: ` ahead of it when there are several
    // (docs/design/ask-user.md): the question is the thing a human scans the card for, and the
    // generic arm's compact JSON is always cut with `…`, which the web card flags as non-ASCII on
    // every question. The web client's `argsSummary` carries the identical arm.
    #[test]
    fn args_summary_shows_the_first_question_of_an_ask_user_call() {
        let one = json!({"questions": [{
            "question": "Which database should the project use?",
            "header": "Database",
            "options": [{"label": "SQLite"}, {"label": "Postgres"}]
        }]});
        let summary = args_summary("ask_user", &one);
        assert_eq!(summary, "Which database should the project use?");
        assert!(
            summary.is_ascii(),
            "nothing here may trip the web card's non-ASCII flag"
        );
        // Several questions: the count, then the first.
        let many = json!({"questions": [
            {"question": "Which database?", "options": [{"label": "a"}, {"label": "b"}]},
            {"question": "Which cache?", "options": [{"label": "a"}, {"label": "b"}]},
            {"question": "Which queue?", "options": [{"label": "a"}, {"label": "b"}]}
        ]});
        assert_eq!(
            args_summary("ask_user", &many),
            "3 questions: Which database?"
        );
        // Line breaks are legal in a question; they become spaces, so the one line stays ASCII
        // (`⏎`, the other arms' flattening, is not).
        let broken = json!({"questions": [{"question": "Pick one.\n\nBe quick about it."}]});
        assert_eq!(
            args_summary("ask_user", &broken),
            "Pick one. Be quick about it."
        );
        // The same ~60-char budget as every other summary, the count included in it.
        let long = json!({"questions": [
            {"question": "q".repeat(80)},
            {"question": "second"}
        ]});
        let summary = args_summary("ask_user", &long);
        assert_eq!(summary.chars().count(), SUMMARY_MAX_CHARS + 1);
        assert!(summary.starts_with("2 questions: qqq"), "{summary}");
        assert!(summary.ends_with('…'));
    }

    // An `ask_user` call with no usable first question falls to the JSON arm — never a panic,
    // never an invented question (the `webfetch` precedent above).
    #[test]
    fn args_summary_ask_user_without_a_usable_first_question_falls_back_to_json() {
        assert_eq!(
            args_summary("ask_user", &json!({"questions": []})),
            r#"{"questions":[]}"#
        );
        assert_eq!(
            args_summary("ask_user", &json!({"questions": [{"question": 7}]})),
            r#"{"questions":[{"question":7}]}"#
        );
        assert_eq!(
            args_summary("ask_user", &json!({"questions": [{"question": "  \n "}]})),
            r#"{"questions":[{"question":"  \n "}]}"#
        );
        assert_eq!(
            args_summary("ask_user", &json!({"questions": "Which?"})),
            r#"{"questions":"Which?"}"#
        );
        // Empty args carry no summary, as for every other tool.
        assert_eq!(args_summary("ask_user", &json!({})), "");
    }

    // Only `ask_user` takes the question arm: another tool's `questions` argument is just JSON.
    #[test]
    fn args_summary_only_ask_user_takes_the_question_arm() {
        assert_eq!(
            args_summary("grep", &json!({"questions": [{"question": "Which?"}]})),
            r#"{"questions":[{"question":"Which?"}]}"#
        );
    }

    // --- Streaming (spec §5.6 (v2) + server spec §6.4.2) --------------------------------

    /// A canned `StreamDelta` journal event for `step`.
    fn delta_event(step: StepId, delta: Delta) -> Event {
        event(EventBody::Journal(JournalEvent::StreamDelta {
            step,
            block: 0,
            delta,
        }))
    }

    /// A canned `RequestStarted` journal event for `step`.
    fn request_started(step: StepId) -> Event {
        event(EventBody::Journal(JournalEvent::RequestStarted {
            step,
            model: "sonnet".to_string(),
            prefix_digest: String::new(),
            params_digest: String::new(),
        }))
    }

    /// A canned `RequestFailed` journal event for `step`.
    fn request_failed(step: StepId) -> Event {
        event(EventBody::Journal(JournalEvent::RequestFailed {
            step,
            error: HarnessError {
                class: ErrorClass::Overloaded,
                recovery: Recovery::Retry,
                message: "provider overloaded".to_string(),
                retry_after_ms: None,
                source: ErrorSource::Harness,
            },
        }))
    }

    /// A canned `AssistantMessage` at `step` with thinking + text and no calls.
    fn assistant_at(step: StepId, thinking: &str, text: &str) -> Event {
        let mut content = Vec::new();
        if !thinking.is_empty() {
            content.push(ContentBlock::Thinking {
                text: thinking.to_string(),
                signature: None,
            });
        }
        if !text.is_empty() {
            content.push(ContentBlock::text(text));
        }
        event(EventBody::Surface(SurfaceEvent::AssistantMessage(
            AssistantMessage {
                step,
                content,
                calls: vec![],
                stop_reason: StopReason::EndTurn,
                source_deltas: vec![],
            },
        )))
    }

    // The step's FIRST delta creates the streaming item; later deltas grow it in place,
    // text and thinking each appending to their own accumulator, in arrival order.
    #[test]
    fn first_delta_creates_the_streaming_item_and_later_deltas_append_in_order() {
        let step = StepId::new(0, 0);
        let mut chat = ChatLog::new();
        chat.push_event(&delta_event(
            step,
            Delta::Thinking {
                text: "hmm ".into(),
            },
        ));
        assert_eq!(
            chat.items(),
            &[ChatItem::Streaming {
                step,
                thinking: "hmm ".to_string(),
                text: String::new(),
            }],
            "the first delta created the item"
        );
        chat.push_event(&delta_event(
            step,
            Delta::Thinking {
                text: "a fixture".into(),
            },
        ));
        chat.push_event(&delta_event(step, Delta::Text { text: "on ".into() }));
        chat.push_event(&delta_event(step, Delta::Text { text: "it".into() }));
        // ToolArgs fragments are hidden — the card appears with the AssistantMessage.
        chat.push_event(&delta_event(
            step,
            Delta::ToolArgs {
                call: ToolCallId::new("t1"),
                json_fragment: "{\"comm".to_string(),
            },
        ));
        assert_eq!(
            chat.items(),
            &[ChatItem::Streaming {
                step,
                thinking: "hmm a fixture".to_string(),
                text: "on it".to_string(),
            }],
            "one item, grown in place, ToolArgs ignored"
        );
    }

    // The step's AssistantMessage REPLACES the streaming item in place: index stable, no
    // duplicate item — and the declared calls' cards append after it, as always.
    #[test]
    fn assistant_message_replaces_the_streaming_item_in_place() {
        let step = StepId::new(0, 0);
        let mut chat = ChatLog::new();
        chat.push_event(&human_message("go"));
        chat.push_event(&delta_event(
            step,
            Delta::Text {
                text: "on it".into(),
            },
        ));
        assert_eq!(chat.len(), 2);

        chat.push_event(&event(EventBody::Surface(SurfaceEvent::AssistantMessage(
            AssistantMessage {
                step,
                content: vec![ContentBlock::text("on it")],
                calls: vec![call("t1", "bash", json!({"command": "cargo test"}))],
                stop_reason: StopReason::ToolUse,
                source_deltas: vec![],
            },
        ))));
        assert_eq!(chat.len(), 3, "replaced in place + one card, no duplicate");
        assert_eq!(
            chat.items()[1],
            ChatItem::Assistant {
                thinking: String::new(),
                text: "on it".to_string(),
                images: Vec::new(),
            },
            "the streaming item's index now holds the event-backed Assistant item"
        );
        assert!(matches!(&chat.items()[2], ChatItem::Tool(_)));
    }

    // REPLAY EQUIVALENCE (spec §5.6 (v2): the projection is deterministically rebuildable):
    // folding the deltas then the message lands on the identical final ChatLog as folding
    // the message alone — live arrival and replay-from-0 agree.
    #[test]
    fn replay_of_deltas_plus_message_equals_message_only_in_final_state() {
        let step = StepId::new(0, 0);
        let message = event(EventBody::Surface(SurfaceEvent::AssistantMessage(
            AssistantMessage {
                step,
                content: vec![
                    ContentBlock::Thinking {
                        text: "hmm a fixture".to_string(),
                        signature: None,
                    },
                    ContentBlock::text("on it"),
                ],
                calls: vec![call("t1", "bash", json!({"command": "cargo test"}))],
                stop_reason: StopReason::ToolUse,
                source_deltas: vec![],
            },
        )));

        let mut live = ChatLog::new();
        live.push_event(&request_started(step));
        live.push_event(&delta_event(
            step,
            Delta::Thinking {
                text: "hmm ".into(),
            },
        ));
        live.push_event(&delta_event(
            step,
            Delta::Thinking {
                text: "a fixture".into(),
            },
        ));
        live.push_event(&delta_event(step, Delta::Text { text: "on ".into() }));
        live.push_event(&delta_event(step, Delta::Text { text: "it".into() }));
        live.push_event(&message);

        let mut replay = ChatLog::new();
        replay.push_event(&message);

        assert_eq!(live, replay, "deltas + message ≡ message-only, final state");
    }

    // A multi-step turn: two request cycles yield two items, each growing then resolving
    // independently — the step id is the match key.
    #[test]
    fn multi_step_turn_streams_and_resolves_one_item_per_step() {
        let step0 = StepId::new(0, 0);
        let step1 = StepId::new(0, 1);
        let mut chat = ChatLog::new();

        chat.push_event(&request_started(step0));
        chat.push_event(&delta_event(
            step0,
            Delta::Text {
                text: "looking".into(),
            },
        ));
        chat.push_event(&assistant_at(step0, "", "looking"));

        chat.push_event(&request_started(step1));
        chat.push_event(&delta_event(
            step1,
            Delta::Text {
                text: "found ".into(),
            },
        ));
        assert_eq!(
            chat.items(),
            &[
                ChatItem::Assistant {
                    thinking: String::new(),
                    text: "looking".to_string(),
                    images: Vec::new(),
                },
                ChatItem::Streaming {
                    step: step1,
                    thinking: String::new(),
                    text: "found ".to_string(),
                },
            ],
            "step 0 resolved, step 1 streaming — matched by step"
        );
        chat.push_event(&delta_event(step1, Delta::Text { text: "it".into() }));
        chat.push_event(&assistant_at(step1, "", "found it"));
        assert_eq!(
            chat.items(),
            &[
                ChatItem::Assistant {
                    thinking: String::new(),
                    text: "looking".to_string(),
                    images: Vec::new(),
                },
                ChatItem::Assistant {
                    thinking: String::new(),
                    text: "found it".to_string(),
                    images: Vec::new(),
                },
            ],
            "two request cycles → two items, each resolved"
        );
    }

    // RequestStarted pre-creates the empty shimmer item; RequestFailed clears it (the
    // warning line remains) — and the removal fixes up a pending echo's index, so a later
    // confirming event still reconciles the right item.
    #[test]
    fn request_failed_clears_a_bare_shimmer_item_and_echoes_survive() {
        let step = StepId::new(0, 0);
        let mut chat = ChatLog::new();
        chat.push_event(&request_started(step));
        assert_eq!(
            chat.items(),
            &[ChatItem::Streaming {
                step,
                thinking: String::new(),
                text: String::new(),
            }],
            "RequestStarted pre-created the shimmer item"
        );
        // A queued submit echoes while the request runs: its index is AFTER the shimmer.
        chat.push_pending_echo("queued line");

        chat.push_event(&request_failed(step));
        assert_eq!(
            chat.items(),
            &[
                ChatItem::User {
                    text: "queued line".to_string(),
                    echo: EchoState::Pending,
                    images: Vec::new(),
                },
                ChatItem::Warning("request failed: provider overloaded".to_string()),
            ],
            "the shimmer is gone; the warning renders; the echo survived the shift"
        );
        // The echo's tracked index shifted with the removal: it still reconciles.
        chat.push_event(&human_message("queued line"));
        assert_eq!(
            chat.items()[0],
            ChatItem::User {
                text: "queued line".to_string(),
                echo: EchoState::Confirmed,
                images: Vec::new(),
            }
        );
    }

    // A call-only AssistantMessage (no content) removes its leftover streaming item — the
    // existing no-empty-Assistant-item rule, extended so no stuck cursor survives.
    #[test]
    fn call_only_message_removes_the_bare_streaming_item() {
        let step = StepId::new(0, 0);
        let mut chat = ChatLog::new();
        chat.push_event(&request_started(step));
        chat.push_event(&event(EventBody::Surface(SurfaceEvent::AssistantMessage(
            AssistantMessage {
                step,
                content: vec![],
                calls: vec![call("t1", "bash", json!({"command": "ls"}))],
                stop_reason: StopReason::ToolUse,
                source_deltas: vec![],
            },
        ))));
        assert_eq!(chat.len(), 1, "the bare streaming item did not survive");
        assert!(matches!(chat.items()[0], ChatItem::Tool(_)));
    }
}
