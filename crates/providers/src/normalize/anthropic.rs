//! Anthropic Messages SSE → `ProviderEvent` (spec §5.2).

use std::collections::{HashMap, VecDeque};

use hephaestus_events::{ContentBlock, Delta, ErrorClass, StopReason, ToolCallId, ToolCallRef};

use crate::classify::{self, WireError};
use crate::error::ProviderError;
use crate::event::{BatchInvalidation, BlockKind, CacheObservation, ProviderEvent, Usage};
use crate::sse::{SseError, SseReader};
use crate::wire::anthropic::{WireContentBlockStart, WireDelta, WireEvent};

/// Per-block accumulator. One entry per open content block, keyed by the wire's `index`.
enum BlockAcc {
    Text {
        text: String,
    },
    Thinking {
        text: String,
        signature: Option<String>,
    },
    ToolUse {
        id: ToolCallId,
        name: String,
        /// Assigned at `content_block_start`, the 0-based index of this call among the tool
        /// calls of this message, in wire order (spec §3.2) — NOT the block index.
        slot: u16,
        json: String,
    },
}

/// Anthropic Messages SSE → `ProviderEvent` (spec §5.2).
///
/// Terminality contract (spec §3.1), which this type is responsible for: zero or more
/// `Ok(_)`, then EITHER exactly one `Ok(Finished)` OR exactly one `Err(_)`, then `None`
/// forever. An `Err` is always the last item. Ending without either is a defect, not a
/// tolerated case — a connection dropped mid-message yields
/// `Err(ProviderError { class: Transport, .. })`.
pub struct AnthropicNormalizer<R: std::io::BufRead> {
    sse: SseReader<R>,
    provider: String,
    fallback_model: String,

    /// Events decoded from the frame currently being processed, drained before the next SSE
    /// frame is read: one wire frame can yield zero, one, or two `ProviderEvent`s (e.g.
    /// `message_stop` can yield `ToolBatchInvalidated` then `Finished`).
    pending: VecDeque<Result<ProviderEvent, ProviderError>>,
    /// Set once a terminal item (`Err`, or `Finished`) has been queued. `next()` still drains
    /// `pending` after this is set, but never calls `self.sse` again.
    terminated: bool,

    blocks: HashMap<u32, BlockAcc>,
    next_tool_slot: u16,
    /// True the instant any `tool_use` block is seen (§3.3: "the message contained at least one
    /// tool-use block") — independent of whether it later closes or parses successfully.
    tool_block_seen: bool,
    any_tool_parsed: bool,

    input_tokens: u64,
    cache_creation_input_tokens: u64,
    cache_read_input_tokens: u64,
    output_tokens: Option<u64>,
    stop_reason_wire: Option<String>,
}

impl<R: std::io::BufRead> AnthropicNormalizer<R> {
    /// `provider` names the configured endpoint, for `ProviderError::provider`.
    /// `fallback_model` is used only if `message_start` omits the model.
    pub fn new(reader: R, provider: String, fallback_model: String) -> Self {
        AnthropicNormalizer {
            sse: SseReader::new(reader),
            provider,
            fallback_model,
            pending: VecDeque::new(),
            terminated: false,
            blocks: HashMap::new(),
            next_tool_slot: 0,
            tool_block_seen: false,
            any_tool_parsed: false,
            input_tokens: 0,
            cache_creation_input_tokens: 0,
            cache_read_input_tokens: 0,
            output_tokens: None,
            stop_reason_wire: None,
        }
    }

    fn internal_error(&self, message: impl Into<String>) -> ProviderError {
        ProviderError {
            class: ErrorClass::Internal,
            provider: self.provider.clone(),
            message: message.into(),
            status: None,
            retry_after_ms: None,
        }
    }

    fn transport_error(&self, message: impl Into<String>) -> ProviderError {
        ProviderError {
            class: ErrorClass::Transport,
            provider: self.provider.clone(),
            message: message.into(),
            status: None,
            retry_after_ms: None,
        }
    }

    /// Terminates the stream with `err`: queues it and marks the iterator fused.
    fn fail(&mut self, err: ProviderError) {
        self.pending.push_back(Err(err));
        self.terminated = true;
    }

    /// Decodes one SSE frame's `data:` payload and queues zero or more `ProviderEvent`s.
    fn ingest(&mut self, data: &str) {
        let event: WireEvent = match serde_json::from_str(data) {
            Ok(event) => event,
            Err(e) => {
                let err = self.internal_error(format!("failed to parse Anthropic SSE frame: {e}"));
                self.fail(err);
                return;
            }
        };

        match event {
            WireEvent::MessageStart { message } => {
                self.input_tokens = message.usage.input_tokens;
                self.cache_creation_input_tokens = message.usage.cache_creation_input_tokens;
                self.cache_read_input_tokens = message.usage.cache_read_input_tokens;
                let model = message.model.unwrap_or_else(|| self.fallback_model.clone());
                self.pending
                    .push_back(Ok(ProviderEvent::MessageStarted { model }));
            }

            WireEvent::ContentBlockStart {
                index,
                content_block,
            } => match content_block {
                WireContentBlockStart::Text => {
                    self.blocks.insert(
                        index,
                        BlockAcc::Text {
                            text: String::new(),
                        },
                    );
                    self.pending.push_back(Ok(ProviderEvent::BlockStarted {
                        block: index,
                        kind: BlockKind::Text,
                    }));
                }
                WireContentBlockStart::Thinking => {
                    self.blocks.insert(
                        index,
                        BlockAcc::Thinking {
                            text: String::new(),
                            signature: None,
                        },
                    );
                    self.pending.push_back(Ok(ProviderEvent::BlockStarted {
                        block: index,
                        kind: BlockKind::Thinking,
                    }));
                }
                WireContentBlockStart::ToolUse { id, name } => {
                    let call = ToolCallId::new(id);
                    let slot = self.next_tool_slot;
                    self.next_tool_slot += 1;
                    self.tool_block_seen = true;
                    self.blocks.insert(
                        index,
                        BlockAcc::ToolUse {
                            id: call.clone(),
                            name: name.clone(),
                            slot,
                            json: String::new(),
                        },
                    );
                    self.pending.push_back(Ok(ProviderEvent::BlockStarted {
                        block: index,
                        kind: BlockKind::ToolUse { call, name },
                    }));
                }
            },

            WireEvent::ContentBlockDelta { index, delta } => match delta {
                WireDelta::TextDelta { text } => match self.blocks.get_mut(&index) {
                    Some(BlockAcc::Text { text: acc }) => {
                        acc.push_str(&text);
                        self.pending.push_back(Ok(ProviderEvent::Delta {
                            block: index,
                            delta: Delta::Text { text },
                        }));
                    }
                    _ => {
                        let err =
                            self.internal_error(format!("text_delta for non-text block {index}"));
                        self.fail(err);
                    }
                },
                WireDelta::ThinkingDelta { thinking } => match self.blocks.get_mut(&index) {
                    Some(BlockAcc::Thinking { text: acc, .. }) => {
                        acc.push_str(&thinking);
                        self.pending.push_back(Ok(ProviderEvent::Delta {
                            block: index,
                            delta: Delta::Thinking { text: thinking },
                        }));
                    }
                    _ => {
                        let err = self.internal_error(format!(
                            "thinking_delta for non-thinking block {index}"
                        ));
                        self.fail(err);
                    }
                },
                WireDelta::SignatureDelta { signature } => match self.blocks.get_mut(&index) {
                    Some(BlockAcc::Thinking { signature: sig, .. }) => {
                        sig.get_or_insert_with(String::new).push_str(&signature);
                        // Emits nothing: accumulated for the block's signature (spec §5.2).
                    }
                    _ => {
                        let err = self.internal_error(format!(
                            "signature_delta for non-thinking block {index}"
                        ));
                        self.fail(err);
                    }
                },
                WireDelta::InputJsonDelta { partial_json } => match self.blocks.get_mut(&index) {
                    Some(BlockAcc::ToolUse { id, json, .. }) => {
                        json.push_str(&partial_json);
                        self.pending.push_back(Ok(ProviderEvent::Delta {
                            block: index,
                            delta: Delta::ToolArgs {
                                call: id.clone(),
                                json_fragment: partial_json,
                            },
                        }));
                    }
                    _ => {
                        let err = self
                            .internal_error(format!("input_json_delta for non-tool block {index}"));
                        self.fail(err);
                    }
                },
            },

            WireEvent::ContentBlockStop { index } => match self.blocks.remove(&index) {
                Some(BlockAcc::Text { text }) => {
                    self.pending.push_back(Ok(ProviderEvent::BlockFinished {
                        block: index,
                        content: ContentBlock::Text { text },
                    }));
                }
                Some(BlockAcc::Thinking { text, signature }) => {
                    self.pending.push_back(Ok(ProviderEvent::BlockFinished {
                        block: index,
                        content: ContentBlock::Thinking { text, signature },
                    }));
                }
                Some(BlockAcc::ToolUse {
                    id,
                    name,
                    slot,
                    json,
                }) => {
                    let accumulated = if json.is_empty() { "{}" } else { json.as_str() };
                    match serde_json::from_str::<serde_json::Value>(accumulated) {
                        Ok(args) => {
                            self.any_tool_parsed = true;
                            self.pending.push_back(Ok(ProviderEvent::ToolCallParsed {
                                block: index,
                                call: ToolCallRef {
                                    id,
                                    slot,
                                    name,
                                    args,
                                },
                            }));
                        }
                        Err(e) => {
                            let err = self.internal_error(format!(
                                "tool '{name}' (call {id:?}) produced unparseable arguments: {e}"
                            ));
                            self.fail(err);
                        }
                    }
                }
                None => {
                    let err = self
                        .internal_error(format!("content_block_stop for unknown block {index}"));
                    self.fail(err);
                }
            },

            WireEvent::MessageDelta { delta, usage } => {
                self.stop_reason_wire = delta.stop_reason;
                self.output_tokens = Some(usage.output_tokens);
            }

            WireEvent::MessageStop => {
                let invalidated =
                    self.tool_block_seen && self.stop_reason_wire.as_deref() == Some("max_tokens");

                if invalidated {
                    self.pending
                        .push_back(Ok(ProviderEvent::ToolBatchInvalidated {
                            reason: BatchInvalidation::LengthStop,
                        }));
                }

                let stop_reason = if invalidated {
                    StopReason::MaxTokens
                } else if self.any_tool_parsed {
                    StopReason::ToolUse
                } else {
                    map_wire_stop_reason(self.stop_reason_wire.as_deref())
                };

                let usage = Usage {
                    input: self.input_tokens,
                    output: self.output_tokens.unwrap_or(0),
                    cache_read: self.cache_read_input_tokens,
                    cache_write: self.cache_creation_input_tokens,
                };
                let cache = CacheObservation {
                    hit: self.cache_read_input_tokens > 0,
                    // Anthropic always reports usage on message_start: an unreported cache
                    // never occurs in this dialect (spec §5.2).
                    unreported: false,
                };

                self.pending.push_back(Ok(ProviderEvent::Finished {
                    stop_reason,
                    usage: Some(usage),
                    cache,
                }));
                self.terminated = true;
            }

            WireEvent::Ping => {}

            WireEvent::Error => {
                let wire = WireError::parse(data);
                let class = classify::classify(None, &wire);
                let message = wire
                    .message
                    .unwrap_or_else(|| "provider reported an error mid-stream".to_string());
                let err = ProviderError {
                    class,
                    provider: self.provider.clone(),
                    message,
                    status: None,
                    retry_after_ms: None,
                };
                self.fail(err);
            }

            WireEvent::Unknown => {}
        }
    }
}

/// Anthropic `stop_reason` → `events::StopReason` (spec §5.4's wire mapping, before the
/// cross-dialect override chain is applied).
fn map_wire_stop_reason(stop_reason: Option<&str>) -> StopReason {
    match stop_reason {
        Some("end_turn") => StopReason::EndTurn,
        Some("tool_use") => StopReason::ToolUse,
        Some("max_tokens") => StopReason::MaxTokens,
        Some("stop_sequence") => StopReason::StopSequence,
        Some("refusal") => StopReason::Refusal,
        // `pause_turn`, any other unrecognized value, and `null` all map to `Error`: `pause_turn`
        // only occurs with server-side tools (never requested in v1), so its appearance means
        // the request was not the one we thought we sent (spec §5.4).
        _ => StopReason::Error,
    }
}

impl<R: std::io::BufRead> Iterator for AnthropicNormalizer<R> {
    type Item = Result<ProviderEvent, ProviderError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(event) = self.pending.pop_front() {
                return Some(event);
            }
            if self.terminated {
                return None;
            }
            match self.sse.next() {
                None => {
                    // Clean EOF with no `message_stop` ever seen: the terminality contract's
                    // second consequence (spec §3.1) — ending without `Finished` and without
                    // `Err` is a defect, never a silent `None`.
                    let err = self.transport_error("connection closed before message_stop");
                    self.fail(err);
                }
                Some(Err(SseError::Truncated { .. })) => {
                    let err = self.transport_error("stream truncated mid-frame");
                    self.fail(err);
                }
                Some(Err(SseError::Io { message })) => {
                    let err = self.transport_error(message);
                    self.fail(err);
                }
                Some(Ok(frame)) => {
                    self.ingest(&frame.data);
                }
            }
        }
    }
}
