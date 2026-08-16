//! The normalized provider-event vocabulary (spec §3).
//!
//! Re-uses the `events` payload types unchanged so `core` wraps rather than converts.

use hephaestus_events::{ContentBlock, Delta, StopReason, ToolCallId, ToolCallRef};

/// One normalized observation from a provider stream (spec §3).
///
/// Re-uses the `events` payload types unchanged so `core` wraps rather than converts.
#[derive(Clone, PartialEq, Debug)]
pub enum ProviderEvent {
    /// The provider accepted the request and named the model serving it, which may differ from
    /// `RequestParams::model` (aliases, `-latest` tags). `core` records THIS one.
    MessageStarted {
        /// The model name as reported by the provider.
        model: String,
    },
    /// A content block opened. `block` is the `block` field of `JournalEvent::StreamDelta`.
    BlockStarted {
        /// The block index within the message.
        block: u32,
        /// What kind of block opened.
        kind: BlockKind,
    },
    /// A streamed fragment. Durable: `core` appends one `StreamDelta` per event.
    Delta {
        /// The block this fragment belongs to.
        block: u32,
        /// The fragment itself.
        delta: Delta,
    },
    /// A text or thinking block closed, carrying the assembled block. The provider assembles
    /// because a thinking signature arrives only at block end and has no home in `Delta`.
    BlockFinished {
        /// The block that closed.
        block: u32,
        /// The fully assembled content.
        content: ContentBlock,
    },
    /// A tool-use block closed and its arguments parsed. Emitted mid-stream, the instant the
    /// block closes — this is what makes design.md 2.3's overlap possible.
    ///
    /// THE tool-call fact: `core` builds `AssistantMessage::calls` from these and nothing else
    /// (spec §3.2).
    ToolCallParsed {
        /// The block that closed.
        block: u32,
        /// The parsed call.
        call: ToolCallRef,
    },
    /// Every `ToolCallParsed` already emitted for this message is void (spec §3.3).
    /// Always followed by exactly one `Finished`.
    ToolBatchInvalidated {
        /// Why the batch was invalidated.
        reason: BatchInvalidation,
    },
    /// The message ended. Exactly one per successful stream, always last.
    Finished {
        /// Why the model stopped generating.
        stop_reason: StopReason,
        /// `None` when the endpoint reported no usage. `core` then emits no `Tokens` metric
        /// rather than emitting zeros the replay runner would later average.
        usage: Option<Usage>,
        /// What was measured about the prefix cache for this request.
        cache: CacheObservation,
    },
}

/// What kind of block opened. `ToolUse` is a LIVE NOTIFICATION ONLY — see spec §3.2. It carries
/// the id and name because they arrive before any argument bytes and a renderer cannot wait.
/// It carries no `slot`: a slot is a durable coordinate, and this event is not durable.
#[derive(Clone, PartialEq, Debug)]
pub enum BlockKind {
    /// Rendered assistant text.
    Text,
    /// The model's private reasoning.
    Thinking,
    /// A tool invocation.
    ToolUse {
        /// The provider's wire id for this call, verbatim.
        call: ToolCallId,
        /// The tool's name, as issued by the model.
        name: String,
    },
}

/// Token accounting for one request, exactly as the provider reported it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Usage {
    /// Input (prompt) tokens.
    pub input: u64,
    /// Output (completion) tokens.
    pub output: u64,
    /// Tokens served from the provider's prefix cache.
    pub cache_read: u64,
    /// Tokens written into the provider's prefix cache.
    pub cache_write: u64,
}

/// What was MEASURED about the prefix cache. Naming a `CacheBreakReason` needs the previous
/// request and is `attribute_cache_break`'s job (Task 3).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CacheObservation {
    /// `cache_read > 0`. An unmeasured cache is never a hit.
    pub hit: bool,
    /// `true` when the endpoint reported no usage at all, so `hit == false` means "unknown",
    /// not "missed". Without this, every local-model request would be attributed a spurious
    /// cache break.
    pub unreported: bool,
}

/// Why an already-emitted tool-call batch was voided (spec §3.3).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BatchInvalidation {
    /// The model hit its output limit with a tool block open or just closed. pi's salvage
    /// hazard: partial argument JSON can validate while being silently incomplete.
    LengthStop,
}
