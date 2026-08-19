//! Generic OpenAI-compatible chat-completions SSE → `ProviderEvent` (spec §5.3).
//!
//! The target is not "OpenAI" but "whatever answers `POST /v1/chat/completions` with SSE" —
//! llama.cpp, vLLM, Ollama, LM Studio, OpenRouter, and OpenAI itself. That means a set of named
//! **tolerance rules**, each of which is a place where this dialect is deliberately more
//! forgiving than the Anthropic one (`normalize/anthropic.rs`). They are listed exhaustively, in
//! code, so "generic" does not quietly become "whatever made the test pass" (spec §10 Q3).

use std::collections::{HashMap, VecDeque};

use hephaestus_events::{ContentBlock, Delta, ErrorClass, StopReason, ToolCallId, ToolCallRef};

use crate::classify::{self, WireError};
use crate::error::ProviderError;
use crate::event::{BatchInvalidation, BlockKind, CacheObservation, ProviderEvent, Usage};
use crate::sse::{SseError, SseFrame, SseReader};
use crate::wire::openai::{WireChoice, WireChunk, WireDelta, WireToolCallDelta};

/// One tool call's accumulator, in first-appearance order.
struct ToolCallAcc {
    id: ToolCallId,
    name: String,
    /// Assigned at first appearance (Tolerance rule 1): the running `1..` counter shared with
    /// thinking, since block 0 is permanently reserved for text.
    block: u32,
    /// Assigned at first appearance: the 0-based index of this call among the tool calls of
    /// this message, in wire order (spec §3.2) — NOT the block index.
    slot: u16,
    json: String,
    /// Guards against double-finalizing a call that `finish_reason` already closed when the
    /// stream's true end (`[DONE]`/EOF) runs the same close routine again.
    finalized: bool,
}

/// Generic OpenAI-compatible chat-completions SSE → `ProviderEvent` (spec §5.3).
/// Same terminality contract as `AnthropicNormalizer` (spec §3.1) — with one deliberate
/// difference: see `Iterator::next`'s clean-EOF arm.
pub struct OpenAiNormalizer<R: std::io::BufRead> {
    sse: SseReader<R>,
    provider: String,
    fallback_model: String,

    /// Events decoded from the chunk currently being processed, drained before the next SSE
    /// frame is read (same pattern as `AnthropicNormalizer`).
    pending: VecDeque<Result<ProviderEvent, ProviderError>>,
    /// Set once a terminal item (`Err`, or `Finished`) has been queued.
    terminated: bool,

    message_started: bool,

    // Tolerance rule 1: blocks are synthesized. Block 0 is reserved for text unconditionally;
    // thinking and tool calls share a `1..` counter, assigned in first-appearance order.
    next_block: u32,
    text_acc: Option<String>,
    thinking_acc: Option<(u32, String)>,

    next_tool_slot: u16,
    calls: Vec<ToolCallAcc>,
    /// Wire `index` → position in `calls`, for tolerance rule 2's index-present path.
    by_index: HashMap<u32, usize>,
    /// The most recently opened, not-yet-finalized call — used both by rule 2's id-fallback
    /// path (an argument fragment with neither `index` nor `id` belongs to this one) and by the
    /// "a tool call's last chunk is the next one starting, or the stream ending" close rule.
    current_call: Option<usize>,
    /// True the instant any tool-call delta is seen (spec §3.3), independent of whether it
    /// later finishes parsing.
    tool_block_seen: bool,
    any_tool_parsed: bool,

    // Tolerance rules 3 and 4: both are simply "was this ever stashed?" at the true end.
    finish_reason_wire: Option<String>,
    usage_seen: bool,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
}

impl<R: std::io::BufRead> OpenAiNormalizer<R> {
    /// `provider` names the configured endpoint, for `ProviderError::provider`.
    /// `fallback_model` is used whenever `MessageStarted` fires from a chunk with no `model`
    /// field — including the no-`delta.role`-at-all case (routine on older llama.cpp/vLLM
    /// builds), where `MessageStarted` is synthesized in front of the first content event
    /// (`ensure_message_started`, spec §5.3's guarantee).
    pub fn new(reader: R, provider: String, fallback_model: String) -> Self {
        OpenAiNormalizer {
            sse: SseReader::new(reader),
            provider,
            fallback_model,
            pending: VecDeque::new(),
            terminated: false,
            message_started: false,
            next_block: 1,
            text_acc: None,
            thinking_acc: None,
            next_tool_slot: 0,
            calls: Vec::new(),
            by_index: HashMap::new(),
            current_call: None,
            tool_block_seen: false,
            any_tool_parsed: false,
            finish_reason_wire: None,
            usage_seen: false,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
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

    /// Guarantees `MessageStarted` (spec §5.3): a no-op if it has already fired (the
    /// `message_started` flag makes double-emission impossible), otherwise queues it using
    /// `model` — the CURRENT chunk's `model` field — falling back to `fallback_model`.
    ///
    /// Called from every content-emitting entry point (first text delta, first
    /// `reasoning_content` delta, and `open_tool_call`), so a stream that never sends
    /// `delta.role` at all still starts its event sequence with `MessageStarted`, synthesized
    /// immediately before whatever content arrives first. Also called (redundantly, but
    /// harmlessly, since it is idempotent) from the `delta.role`-present path in
    /// `ingest_chunk`: it still fires on the first chunk carrying `role`, using THAT chunk's
    /// model, even if that chunk carries no content of its own.
    ///
    /// That keeps behaviour byte-identical to before this method existed **only for streams
    /// where `role` arrives on or before the first content-bearing event** — the only shape
    /// the pre-fix code handled. When `role` arrives AFTER the first content (a stream this
    /// method's idempotency newly tolerates), the content-triggered call wins instead and
    /// `MessageStarted` fires earlier than the pre-fix code would have — a deliberate behavior
    /// change (spec §5.3, branch review I1), not a byte-identical replay of the old path.
    ///
    /// Never called when nothing at all arrives (an empty or keepalive-only 200, spec §9.6):
    /// there is no content-emitting entry point to call it from, so `finalize` reports a bare
    /// `Finished` with no `MessageStarted` ever queued — the exact boundary
    /// `empty_and_keepalive_only_200_yield_finished_with_no_message_started`
    /// (`tests/normalize_openai.rs`) pins.
    fn ensure_message_started(&mut self, model: &Option<String>) {
        if !self.message_started {
            let model = model.clone().unwrap_or_else(|| self.fallback_model.clone());
            self.pending
                .push_back(Ok(ProviderEvent::MessageStarted { model }));
            self.message_started = true;
        }
    }

    /// Opens a new tool call. Per the "a tool call's last chunk is (the next one starting, or
    /// the stream ending)" rule (spec §5.3), starting a new call is exactly what closes
    /// whichever call was previously open — so this always finalizes `current_call` first.
    ///
    /// Returns `None` when finalizing the previous call just terminated the stream (its
    /// arguments never became valid JSON): the terminality contract (spec §3.1) requires an
    /// `Err`, once queued, to be the LAST item, so the caller must stop immediately rather than
    /// opening — and then pushing `BlockStarted`/`Delta` events for — the next call.
    ///
    /// `model` is the chunk currently being ingested, threaded through so `ensure_message_started`
    /// can synthesize `MessageStarted` here when a tool call is the very first content-bearing
    /// event of a no-`delta.role` stream (spec §5.3).
    fn open_tool_call(
        &mut self,
        id: String,
        name: String,
        model: &Option<String>,
    ) -> Option<usize> {
        if let Some(prev) = self.current_call.take() {
            self.finalize_tool_call(prev);
            if self.terminated {
                return None;
            }
        }
        self.ensure_message_started(model);
        let block = self.next_block;
        self.next_block += 1;
        let slot = self.next_tool_slot;
        self.next_tool_slot += 1;
        self.tool_block_seen = true;
        let call_id = ToolCallId::new(id);
        self.calls.push(ToolCallAcc {
            id: call_id.clone(),
            name: name.clone(),
            block,
            slot,
            json: String::new(),
            finalized: false,
        });
        let pos = self.calls.len() - 1;
        self.current_call = Some(pos);
        self.pending.push_back(Ok(ProviderEvent::BlockStarted {
            block,
            kind: BlockKind::ToolUse {
                call: call_id,
                name,
            },
        }));
        Some(pos)
    }

    /// Parses `calls[pos]`'s accumulated JSON and emits `ToolCallParsed`, or fails the stream
    /// naming the tool (mirrors `AnthropicNormalizer`'s `content_block_stop` handling). A no-op
    /// if already finalized — `finish_reason` and the true stream end can both trigger a close
    /// of the same still-open call.
    fn finalize_tool_call(&mut self, pos: usize) {
        if self.calls[pos].finalized {
            return;
        }
        self.calls[pos].finalized = true;

        let (id, name, block, slot, json) = {
            let acc = &self.calls[pos];
            (
                acc.id.clone(),
                acc.name.clone(),
                acc.block,
                acc.slot,
                acc.json.clone(),
            )
        };
        let accumulated = if json.is_empty() {
            "{}".to_string()
        } else {
            json
        };
        match serde_json::from_str::<serde_json::Value>(&accumulated) {
            Ok(args) => {
                self.any_tool_parsed = true;
                self.pending.push_back(Ok(ProviderEvent::ToolCallParsed {
                    block,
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

    /// Correlates one `delta.tool_calls[i]` entry to a call and appends its argument fragment.
    /// Implements tolerance rule 2 (spec §5.3): index-present servers correlate on `index`;
    /// index-absent servers (some vLLM/llama.cpp builds) are handled by the fallback — a chunk
    /// carrying an `id` starts a new call, and an argument-only chunk belongs to whichever call
    /// is currently open.
    ///
    /// `model` is the chunk currently being ingested, threaded through to `open_tool_call` (spec
    /// §5.3's `MessageStarted` guarantee).
    fn handle_tool_call_delta(&mut self, entry: WireToolCallDelta, model: &Option<String>) {
        let target = match entry.index {
            Some(idx) => match self.by_index.get(&idx).copied() {
                Some(pos) => pos,
                None => {
                    let Some(id) = entry.id.clone() else {
                        let err = self.internal_error(format!(
                            "tool_calls delta introduced index {idx} with no id"
                        ));
                        self.fail(err);
                        return;
                    };
                    let name = entry
                        .function
                        .as_ref()
                        .and_then(|f| f.name.clone())
                        .unwrap_or_default();
                    // `open_tool_call` may have just finalized (and failed) the previously open
                    // call — propagate that immediately rather than registering/using a call
                    // that was never opened (spec §3.1: nothing may follow the `Err` it queued).
                    let Some(pos) = self.open_tool_call(id, name, model) else {
                        return;
                    };
                    self.by_index.insert(idx, pos);
                    pos
                }
            },
            None => match entry.id.clone() {
                Some(id) => {
                    let name = entry
                        .function
                        .as_ref()
                        .and_then(|f| f.name.clone())
                        .unwrap_or_default();
                    let Some(pos) = self.open_tool_call(id, name, model) else {
                        return;
                    };
                    pos
                }
                None => match self.current_call {
                    Some(pos) => pos,
                    None => {
                        let err = self.internal_error(
                            "tool_calls argument fragment with no id, no index, and no open call",
                        );
                        self.fail(err);
                        return;
                    }
                },
            },
        };

        if let Some(fragment) = entry.function.and_then(|f| f.arguments)
            && !fragment.is_empty()
        {
            let acc = &mut self.calls[target];
            acc.json.push_str(&fragment);
            let block = acc.block;
            let call = acc.id.clone();
            self.pending.push_back(Ok(ProviderEvent::Delta {
                block,
                delta: Delta::ToolArgs {
                    call,
                    json_fragment: fragment,
                },
            }));
        }
    }

    /// Closes whatever content is currently open: any open thinking block, any open text block,
    /// and the currently open tool call, in that order. Called both when `finish_reason` arrives
    /// (the wire table's "`BlockFinished` for any open text/thinking block first") and at the
    /// stream's true end, so it must be idempotent — `Option::take` makes the second call a
    /// no-op.
    fn close_open_content(&mut self) {
        if let Some((block, text)) = self.thinking_acc.take() {
            self.pending.push_back(Ok(ProviderEvent::BlockFinished {
                block,
                content: ContentBlock::Thinking {
                    text,
                    signature: None,
                },
            }));
        }
        if let Some(text) = self.text_acc.take() {
            self.pending.push_back(Ok(ProviderEvent::BlockFinished {
                block: 0,
                content: ContentBlock::Text { text },
            }));
        }
        if let Some(pos) = self.current_call.take() {
            self.finalize_tool_call(pos);
        }
    }

    /// Decodes one SSE frame and queues zero or more `ProviderEvent`s (or fails the stream).
    fn ingest(&mut self, frame: SseFrame) {
        let data = frame.data.trim();

        // Tolerance rule 6 (spec §5.3): trailing `[DONE]` is optional. Handled here rather than
        // in `Iterator::next` so the true-end logic (`finalize`) has one call site regardless of
        // whether the stream ends at `[DONE]` or at EOF.
        if data == "[DONE]" {
            if !self.terminated {
                self.finalize();
            }
            return;
        }

        // An error frame arrives one of two ways on this wire: Anthropic-style, with an explicit
        // `event: error` name (some proxies add this even on the generic dialect); or bare, as a
        // `data:` line whose JSON has a top-level, NON-NULL `"error"` key and no `event:` name at
        // all — a server that started an event-stream response and then failed before it ever
        // picked an event name ("non-SSE error bodies", the plan's shared-with-Task-4 note).
        // Detected on shape rather than the `event:` label so both funnel through the one
        // classifier both dialects share.
        //
        // The non-null check matters: several OpenAI-compatible gateways carry a nullable
        // `error` field on EVERY chunk, present but `"error": null` on success, so
        // `v.get("error").is_some()` alone would fail the first chunk of every stream those
        // gateways serve.
        let looks_like_error = frame.event.as_deref() == Some("error")
            || serde_json::from_str::<serde_json::Value>(data)
                .ok()
                .is_some_and(|v| v.get("error").is_some_and(|e| !e.is_null()));
        if looks_like_error {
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
            return;
        }

        match serde_json::from_str::<WireChunk>(data) {
            Ok(chunk) => self.ingest_chunk(chunk),
            Err(e) => {
                let err = self
                    .internal_error(format!("failed to parse OpenAI-compatible SSE frame: {e}"));
                self.fail(err);
            }
        }
    }

    fn ingest_chunk(&mut self, chunk: WireChunk) {
        let WireChunk {
            model,
            choices,
            usage,
        } = chunk;

        if let Some(choice) = choices.into_iter().next() {
            let WireChoice {
                delta,
                finish_reason,
            } = choice;
            let WireDelta {
                role,
                content,
                reasoning_content,
                tool_calls,
                // The unknown-field tripwire (`wire/openai.rs`'s module doc): read only in that
                // module's own tests, never here — production behavior is unchanged.
                unknown: _,
            } = delta;

            // spec §5.3's guarantee: fires on the first chunk carrying `role`, using THAT
            // chunk's model — `ensure_message_started` is idempotent, so this is exactly the
            // pre-fix `!self.message_started && role.is_some()` gate, unchanged in effect.
            if role.is_some() {
                self.ensure_message_started(&model);
            }

            if let Some(text) = content
                && !text.is_empty()
            {
                if self.text_acc.is_none() {
                    // No-role streams (spec §5.3's guarantee, branch review I1): the first
                    // content-bearing event of a stream that never sent `delta.role` at all
                    // synthesizes MessageStarted immediately in front of it, using this chunk's
                    // model. A no-op if `role` already started it above.
                    self.ensure_message_started(&model);
                    self.text_acc = Some(String::new());
                    self.pending.push_back(Ok(ProviderEvent::BlockStarted {
                        block: 0,
                        kind: BlockKind::Text,
                    }));
                }
                self.text_acc.as_mut().unwrap().push_str(&text);
                self.pending.push_back(Ok(ProviderEvent::Delta {
                    block: 0,
                    delta: Delta::Text { text },
                }));
            }

            if let Some(reasoning) = reasoning_content
                && !reasoning.is_empty()
            {
                if self.thinking_acc.is_none() {
                    // Same guarantee as the text branch above, for a no-role stream whose first
                    // content is a `reasoning_content` delta instead.
                    self.ensure_message_started(&model);
                    let block = self.next_block;
                    self.next_block += 1;
                    self.thinking_acc = Some((block, String::new()));
                    self.pending.push_back(Ok(ProviderEvent::BlockStarted {
                        block,
                        kind: BlockKind::Thinking,
                    }));
                }
                let (block, acc) = self.thinking_acc.as_mut().unwrap();
                acc.push_str(&reasoning);
                self.pending.push_back(Ok(ProviderEvent::Delta {
                    block: *block,
                    delta: Delta::Thinking { text: reasoning },
                }));
            }

            for tc in tool_calls {
                // `handle_tool_call_delta` -> `open_tool_call` calls `ensure_message_started`
                // itself when it opens a new block, covering the no-role stream whose first
                // content is a tool call.
                self.handle_tool_call_delta(tc, &model);
                if self.terminated {
                    return;
                }
            }

            if let Some(fr) = finish_reason {
                self.finish_reason_wire = Some(fr);
                self.close_open_content();
                // `close_open_content` may finalize (and fail) a still-open tool call. Stop
                // immediately rather than falling through to the usage stash below — harmless
                // today (it sets bookkeeping fields, not events), but the terminality contract
                // (spec §3.1) is a property of the whole call chain, not of what currently
                // happens to follow a given call site.
                if self.terminated {
                    return;
                }
            }
        }

        if let Some(usage) = usage {
            self.usage_seen = true;
            self.input_tokens = usage.prompt_tokens;
            self.output_tokens = usage.completion_tokens;
            self.cache_read_tokens = usage
                .prompt_tokens_details
                .map(|d| d.cached_tokens)
                .unwrap_or(0);
        }
    }

    /// Computes and queues `Finished` (plus `ToolBatchInvalidated` if applicable), then fuses
    /// the iterator. The one call site for both the `[DONE]` end and the tolerated-clean-EOF end
    /// (spec §5.3 tolerance rule 3, RULED at §10 Q3): a stream that closes cleanly without ever
    /// reporting a `finish_reason` is not a failure here. §9.6 records the accepted limitation
    /// this masks — a crashed local server that drops the connection right after its last
    /// content chunk reads identically to a well-behaved server that simply omits the field —
    /// and names the per-endpoint quirks config as the flagged follow-up experiment. The blast
    /// radius is bounded on purpose: a connection that drops MID-FRAME is `SseError::Truncated`,
    /// which `Iterator::next` maps to `ErrorClass::Transport` regardless of this function — only
    /// a *cleanly closed* incomplete response is affected. `truncated_stream_is_transport_error`
    /// (in `tests/normalize_openai.rs`) is what keeps this boundary honest.
    ///
    /// `close_open_content` can itself fail the stream — finalizing a still-open tool call whose
    /// arguments never became valid JSON. When it does, this function must stop immediately: the
    /// terminality contract (spec §3.1) requires the `Err` it just queued to be the LAST item, so
    /// a turn that failed to parse its arguments must never also report a successful `Finished`.
    fn finalize(&mut self) {
        self.close_open_content();
        if self.terminated {
            return;
        }

        let invalidated =
            self.tool_block_seen && self.finish_reason_wire.as_deref() == Some("length");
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
            map_wire_finish_reason(self.finish_reason_wire.as_deref())
        };

        let (usage, cache) = if self.usage_seen {
            (
                Some(Usage {
                    input: self.input_tokens,
                    output: self.output_tokens,
                    cache_read: self.cache_read_tokens,
                    // Tolerance rule 5 (spec §5.3): no OpenAI-compatible endpoint exposes a
                    // cache-write count, and inventing one would corrupt design.md 2.7's metric.
                    cache_write: 0,
                }),
                CacheObservation {
                    hit: self.cache_read_tokens > 0,
                    unreported: false,
                },
            )
        } else {
            // Tolerance rule 4 (spec §5.3): a missing `usage` is `None`, and the cache is
            // reported unmeasured (`unreported: true`) rather than missed.
            (
                None,
                CacheObservation {
                    hit: false,
                    unreported: true,
                },
            )
        };

        self.pending.push_back(Ok(ProviderEvent::Finished {
            stop_reason,
            usage,
            cache,
        }));
        self.terminated = true;
    }
}

/// OpenAI `finish_reason` → `events::StopReason` (spec §5.4's wire mapping, before the
/// cross-dialect override chain — invalidated → `MaxTokens`, any tool parsed → `ToolUse` — is
/// applied in `finalize`).
fn map_wire_finish_reason(finish_reason: Option<&str>) -> StopReason {
    match finish_reason {
        // Tolerance rule 3 (spec §5.3, RULED at §10 Q3 — see `OpenAiNormalizer::finalize`'s doc
        // comment for the accepted-limitation cross-reference to spec §9.6): a stream that never
        // reports a `finish_reason` at all is treated as a polite `EndTurn`, not an error. This
        // is the sharpest tolerance rule in the dialect: a crashed local server that drops the
        // connection cleanly right after its last content chunk is indistinguishable, on the
        // wire, from a well-behaved server that simply omits the field, and rule 3 resolves that
        // ambiguity in favour of the polite reading. Bounded on purpose: a MID-FRAME drop is
        // still `SseError::Truncated` → `ErrorClass::Transport`, never this. The fix, when local
        // models are actually run, is the per-endpoint quirks config flagged at spec §10 Q3 —
        // not a heuristic guessed at here.
        None => StopReason::EndTurn,
        Some("stop") => StopReason::EndTurn,
        Some("tool_calls") => StopReason::ToolUse,
        Some("length") => StopReason::MaxTokens,
        Some("content_filter") => StopReason::Refusal,
        // The pre-`tool_calls` OpenAI API's finish reason (spec §5.4's table). Kept for servers
        // that still speak it, even though this dialect never emits the matching
        // `delta.function_call` shape (out of scope — see the module doc on `wire/openai.rs`).
        Some("function_call") => StopReason::ToolUse,
        // Not in spec §5.4's table: a value no known server in the table sends. Treated the same
        // as Anthropic's `pause_turn`/unknown fallback (spec §5.4) rather than silently guessed
        // at — this dialect tolerates *absence*, never gibberish.
        Some(_) => StopReason::Error,
    }
}

impl<R: std::io::BufRead> Iterator for OpenAiNormalizer<R> {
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
                    // Clean EOF. Unlike `AnthropicNormalizer` (spec §3.1: a dropped connection
                    // is ALWAYS `Transport` there), this is tolerance rule 3's territory —
                    // `finalize` decides the outcome from whatever was actually observed.
                    self.finalize();
                }
                Some(Err(SseError::Truncated { .. })) => {
                    // Never tolerated, regardless of rule 3: a frame cut off mid-write is a
                    // transport-level fact, not a politely-finished stream (spec §9.6's bound).
                    let err = self.transport_error("stream truncated mid-frame");
                    self.fail(err);
                }
                Some(Err(SseError::Io { message })) => {
                    let err = self.transport_error(message);
                    self.fail(err);
                }
                Some(Ok(frame)) => self.ingest(frame),
            }
        }
    }
}
