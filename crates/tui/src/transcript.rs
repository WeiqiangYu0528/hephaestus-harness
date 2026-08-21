//! The append-only transcript model (plan Task 4; spec tui-crate.md §6).
//!
//! The transcript is a `Vec<Block>` in seq order: blocks are appended as notifications
//! arrive and **never mutated** — the transcript is itself append-only, which makes scroll
//! positions stable and rendering a pure function of `(blocks, viewport)` (spec §6). A
//! `Shadow` event appends a block *describing* the shadowing; it does not reach back and
//! rewrite the shadowed block, because the transcript renders the log, not the projection.
//!
//! Blocks carry the **data to render**, not rendered lines: rendering happens at draw time
//! via `render.rs`, so this model (and `app.rs`, which owns a [`Transcript`]) stays free of
//! any widget type (plan Task 4 done criterion: `app.rs` has no `use ratatui`). Non-event
//! blocks exist because screens push local notices, command output, and wire-trace lines
//! into the same scrollback (spec §5.3's command results, §8's inline notices).

use hephaestus_events::{Event, Seq};
use hephaestus_protocol::{ContextView, RepairAction, RpcError};

/// What one transcript block holds — the typed data a `render.rs` function turns into lines
/// at draw time (spec §6).
#[derive(Clone, PartialEq, Debug)]
pub enum BlockBody {
    /// One wire event, exactly as the subscription (or a `log/events` reply) delivered it.
    /// Spec §6: "each block one event's rendered lines plus its `Seq`" — the event is kept
    /// whole and the lines are derived at draw time by `render::render_event`.
    Event(Event),
    /// A local notice: the queued/refused-submit notices of spec §3.1, the pre-core fallback
    /// note (cli spec §3.2/§3.3, preserved by spec §5.2), and command results such as
    /// `exported N events` (spec §8).
    Notice(String),
    /// An error banner for non-protocol failures: an undecodable frame, a stray response id
    /// (spec §3.1's "banner that names the stray id"), or the server closing the connection.
    Banner(String),
    /// A server-typed RPC error, rendered at draw time via `render::render_error` (which
    /// keeps the cli spec §5.3 recovery-hint rendering).
    Error(RpcError),
    /// Repairs announced by `session/resume` — a crash-recovered session announces its
    /// repair, it does not hide it (spec §5.1); rendered via `render::render_repairs`.
    Repairs(Vec<RepairAction>),
    /// A `ContextView` from `log/context` — `/context` renders the projection as a block in
    /// the transcript (spec §5.3); rendered via `render::render_context`.
    Context(ContextView),
    /// One dim wire-trace line from the `/wire` toggle (spec §5.3): every frame, both
    /// directions, interleaved with the conversation.
    Trace {
        /// `true` for a frame this client sent, `false` for one it received.
        outgoing: bool,
        /// The raw NDJSON line, newline trimmed.
        line: String,
    },
}

/// One appended transcript block: ordering identity plus the data to render (spec §6).
#[derive(Clone, PartialEq, Debug)]
pub struct Block {
    /// The event's `Seq` for event blocks — the ordering/test identity spec §6 requires.
    /// Local blocks (notices, banners, command output, traces) have none: they sit in the
    /// scrollback at their arrival position but carry no log coordinate.
    pub seq: Option<Seq>,
    /// The data to render at draw time.
    pub body: BlockBody,
}

impl Block {
    /// An event block, carrying the event's own `Seq` as its identity (spec §6).
    pub fn event(event: Event) -> Self {
        Block {
            seq: Some(event.seq),
            body: BlockBody::Event(event),
        }
    }

    /// A local notice block (no log coordinate).
    pub fn notice(text: impl Into<String>) -> Self {
        Block {
            seq: None,
            body: BlockBody::Notice(text.into()),
        }
    }

    /// An error-banner block (no log coordinate).
    pub fn banner(text: impl Into<String>) -> Self {
        Block {
            seq: None,
            body: BlockBody::Banner(text.into()),
        }
    }
}

/// The transcript: an append-only `Vec<Block>` in seq order (spec §6).
///
/// The only mutation this type offers is [`Transcript::push`] — existing blocks can never be
/// rewritten through this API, which is what keeps scroll positions stable and rendering a
/// pure function of the blocks (spec §6). Switching sessions replaces the whole value with
/// `Transcript::new()` (a *different* transcript, not a mutation of this one).
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Transcript {
    blocks: Vec<Block>,
}

impl Transcript {
    /// An empty transcript.
    pub fn new() -> Self {
        Transcript { blocks: Vec::new() }
    }

    /// Append one block at the tail — the transcript's only mutation (spec §6).
    pub fn push(&mut self, block: Block) {
        self.blocks.push(block);
    }

    /// All blocks, in append (= arrival = seq) order.
    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    /// The most recently appended block, if any.
    pub fn last(&self) -> Option<&Block> {
        self.blocks.last()
    }

    /// Number of blocks.
    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    /// Whether the transcript holds no blocks yet.
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_events::{EventBody, JournalEvent, SessionId, StepId, Timestamp};

    /// A minimal journal event at `seq` (arbitrary fixture shape).
    fn event_at(seq: u64) -> Event {
        Event {
            seq: Seq(seq),
            session: SessionId::new("s1"),
            at: Timestamp(0),
            body: EventBody::Journal(JournalEvent::StepStarted {
                step: StepId::new(0, 0),
            }),
        }
    }

    #[test]
    fn blocks_append_in_order_and_event_blocks_carry_their_seq() {
        let mut transcript = Transcript::new();
        assert!(transcript.is_empty());

        transcript.push(Block::event(event_at(4)));
        transcript.push(Block::notice("a local notice"));
        transcript.push(Block::event(event_at(5)));

        assert_eq!(transcript.len(), 3);
        let seqs: Vec<Option<Seq>> = transcript.blocks().iter().map(|b| b.seq).collect();
        // Event blocks carry their own Seq as identity; local blocks carry none (spec §6).
        assert_eq!(seqs, vec![Some(Seq(4)), None, Some(Seq(5))]);
        assert!(matches!(
            transcript.last(),
            Some(Block {
                seq: Some(Seq(5)),
                body: BlockBody::Event(_)
            })
        ));
    }
}
