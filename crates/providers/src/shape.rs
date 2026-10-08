//! `ModelContext` → wire request body, for both dialects (spec §4.1–§4.2).

use hephaestus_events::{
    BlobSource, ContentBlock, ContextNode, ErrorClass, ModelContext, NodeBody, StepId,
    SystemPrompt, ToolSchemaSnapshot,
};
use serde_json::{Value, json};

use crate::digest::digest_json;
use crate::{PrefixWitness, ProviderConfig, ProviderError, RequestParams};

/// The output of the pure phase. `body` is a `Value` rather than a string so shaping tests
/// assert on structure and the transport owns serialization.
#[derive(Clone, PartialEq, Debug)]
pub struct ShapedRequest {
    /// The wire request body.
    pub body: serde_json::Value,
    /// The prefix witness for this request.
    pub witness: PrefixWitness,
    /// What shaping had to discard to produce a request the wire would accept (spec §4.4).
    pub diagnostics: ShapingDiagnostics,
}

/// The divergence between what the log says is model-visible and what the wire actually
/// carried. Spec §10 Q2 is RULED (b): drop *and* measure. A silent drop hides exactly what a
/// research platform exists to observe.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ShapingDiagnostics {
    /// `Thinking` blocks dropped for lack of a signature (Anthropic rejects unsigned thinking).
    /// Most likely source: an imported Claude Code session (design.md 3.9).
    pub thinking_dropped_unsigned: u32,
    /// `Thinking` blocks dropped because the target dialect cannot represent them at all (the
    /// OpenAI-compatible path). Non-zero means a session crossed dialects.
    pub thinking_dropped_unsupported: u32,
    /// `Image` blocks dropped because the target position cannot represent one — an OpenAI-compatible
    /// `tool` message, or an assistant message (Ruling B1). Non-zero means a session with images
    /// crossed dialects or was imported.
    pub image_dropped_unsupported: u32,
    /// `Image` blocks dropped because the `BlobSource` had no bytes for the hash. Non-zero means the
    /// blob table and the log disagree — a copied `.db` missing rows, or a hand-edited jsonl import.
    /// This one should always be zero and is worth an alert, not just a count.
    pub image_dropped_unresolved: u32,
}

impl ShapingDiagnostics {
    /// `true` when shaping discarded nothing.
    pub fn is_clean(&self) -> bool {
        self.thinking_dropped_unsigned == 0
            && self.thinking_dropped_unsupported == 0
            && self.image_dropped_unsupported == 0
            && self.image_dropped_unresolved == 0
    }

    /// Rendered for `JournalEvent::RecoveryApplied { detail }`. **`None` when clean**, so
    /// `core`'s call site is `if let Some(detail) = …` and a clean request logs nothing.
    pub fn detail(&self) -> Option<String> {
        if self.is_clean() {
            return None;
        }
        let mut parts = Vec::new();
        if self.thinking_dropped_unsigned > 0 {
            parts.push(format!(
                "{} thinking block(s) dropped: no signature",
                self.thinking_dropped_unsigned
            ));
        }
        if self.thinking_dropped_unsupported > 0 {
            parts.push(format!(
                "{} thinking block(s) dropped: dialect does not support thinking",
                self.thinking_dropped_unsupported
            ));
        }
        if self.image_dropped_unsupported > 0 {
            parts.push(format!(
                "{} image block(s) dropped: target position cannot represent an image",
                self.image_dropped_unsupported
            ));
        }
        if self.image_dropped_unresolved > 0 {
            parts.push(format!(
                "{} image block(s) dropped: blob source had no bytes for the hash",
                self.image_dropped_unresolved
            ));
        }
        Some(parts.join("; "))
    }
}

/// The `StepId` a node belongs to, or `None` for a `Preamble`-keyed node. `project()` never
/// actually puts a `Preamble`-keyed node into `ctx.nodes()` (the preamble becomes
/// `ModelContext::system_prompt()`/`tools()` instead), but this crate does not get to assume
/// that from the outside: `ContextNode` is a public `events` type and nothing here should
/// panic if that ever changes. Shared by both dialects' message walk AND the breakpoint
/// computation, so the two cannot disagree about what a stepless node means (spec §4.1).
fn node_step(node: &ContextNode) -> Option<StepId> {
    node.key().step()
}

/// Builds an `InvalidRequest` error for a context this crate cannot turn into a valid request.
fn invalid_request(config: &ProviderConfig, message: impl Into<String>) -> ProviderError {
    ProviderError {
        class: ErrorClass::InvalidRequest,
        provider: config.name.clone(),
        message: message.into(),
        status: None,
        retry_after_ms: None,
    }
}

/// Digest input for the tool catalog, destructured field by field so a field `events` adds to
/// `ToolSchemaSnapshot` — a type outside this crate's control — is a compile error here rather
/// than a silently-undigested field (spec §4.4).
fn tools_digest_value(tools: &[ToolSchemaSnapshot]) -> Value {
    Value::Array(
        tools
            .iter()
            .map(|tool| {
                let ToolSchemaSnapshot {
                    name,
                    description,
                    input_schema,
                } = tool;
                json!({
                    "name": name,
                    "description": description,
                    "input_schema": input_schema,
                })
            })
            .collect(),
    )
}

/// Digest input for everything in `RequestParams` except `model`, which has its own witness
/// field. Destructured so a field added to `RequestParams` is a compile error here (spec §4.4).
fn params_digest_value(params: &RequestParams) -> Value {
    let RequestParams {
        model: _model,
        max_output_tokens,
        temperature,
        top_p,
        stop_sequences,
        reasoning_effort,
    } = params;
    let mut digested = json!({
        "max_output_tokens": max_output_tokens,
        "temperature": temperature,
        "top_p": top_p,
        "stop_sequences": stop_sequences,
    });
    // `reasoning_effort` joins the digested object ONLY when a level is set. A request that
    // chooses none must digest exactly as it did before the field existed (a `null` here would
    // move every digest already in every log, and break the cache-break attribution of a
    // session that spans the upgrade); a request that chooses one digests differently, which is
    // how `RequestStarted.params_digest` shows that the level changed. Dialect-independent, like
    // the rest of `build_witness`: `shape_anthropic` keeps the level out of the wire body but not
    // out of this digest, so there is one digest rule, not one per dialect.
    if let Some(effort) = reasoning_effort {
        digested["reasoning_effort"] = json!(effort);
    }
    digested
}

/// `PrefixWitness::provider`, destructured from `ProviderConfig` so a field added there is a
/// decision this crate has to make, not a silent no-op (spec §4.4).
fn provider_name(config: &ProviderConfig) -> String {
    let ProviderConfig {
        name,
        base_url: _base_url,
        api_key: _api_key,
        extra_headers: _extra_headers,
    } = config;
    name.clone()
}

/// Digest input for the system prompt: the shaped text, or the absence of one. `None` and
/// `Some(SystemPrompt(""))` digest IDENTICALLY — both omit `system` on the wire, in both
/// dialects (spec §4.1).
fn system_digest_value(system_prompt: Option<&SystemPrompt>) -> Value {
    match system_prompt {
        Some(prompt) => json!(prompt.0),
        None => Value::Null,
    }
}

/// `ctx.system_prompt()`, filtered to `None` for an empty string too — the one place both
/// dialects agree an empty preamble and no preamble at all shape identically (spec §4.1–§4.2).
fn effective_system_prompt(ctx: &ModelContext) -> Option<&SystemPrompt> {
    ctx.system_prompt().filter(|prompt| !prompt.0.is_empty())
}

/// One shaped wire message, generic across dialects: its digest input — the message's content,
/// deliberately WITHOUT any `cache_control` marker, which is an artifact of THIS request's
/// rolling breakpoint position and would otherwise make an unchanged message's digest move
/// under ordinary history growth — and the highest `StepId` among the nodes that contributed
/// to it.
struct DigestableMessage {
    digest_input: Value,
    max_step: StepId,
}

/// Index of the last message strictly outside `highest_step` — the rolling breakpoint, at
/// message granularity. `None` when every message belongs to `highest_step` (the first request
/// of a session: no settled history yet).
///
/// "Outside the current step" is defined on the message, not the block: a message belongs to
/// the highest `StepId` among the nodes that contributed to it, so a message spanning a step
/// boundary (a step's `Results` coalescing with the next step's `Prelude`) belongs wholly to
/// the later step and is never a breakpoint candidate (spec §4.1).
fn rolling_breakpoint_index(messages: &[DigestableMessage], highest_step: StepId) -> Option<usize> {
    messages
        .iter()
        .rposition(|message| message.max_step < highest_step)
}

/// `PrefixWitness::message_digests`: one digest per message up to and including the rolling
/// breakpoint — exactly the cacheable region. Empty when there is no settled history yet.
fn message_digests(messages: &[DigestableMessage], highest_step: Option<StepId>) -> Vec<u64> {
    let Some(highest_step) = highest_step else {
        return Vec::new();
    };
    match rolling_breakpoint_index(messages, highest_step) {
        Some(idx) => messages[..=idx]
            .iter()
            .map(|message| digest_json(&message.digest_input))
            .collect(),
        None => Vec::new(),
    }
}

/// Builds the `PrefixWitness` for a request. `system`/`tools`/`params` are dialect-independent
/// (the shaped text is the same regardless of wire wrapping); `message_digests` is supplied by
/// the caller because it IS dialect-specific — the two dialects coalesce nodes into messages
/// differently, and shaping drops differ (Anthropic drops only unsigned thinking; OpenAI drops
/// all thinking).
fn build_witness(
    ctx: &ModelContext,
    params: &RequestParams,
    config: &ProviderConfig,
    message_digests: Vec<u64>,
) -> PrefixWitness {
    PrefixWitness {
        provider: provider_name(config),
        model: params.model.clone(),
        system_digest: digest_json(&system_digest_value(effective_system_prompt(ctx))),
        tools_digest: digest_json(&tools_digest_value(ctx.tools())),
        params_digest: digest_json(&params_digest_value(params)),
        message_digests,
    }
}

/// Reorders `blocks` so every `{"type":"thinking"}` block leads, in encounter order, followed
/// by the rest, in encounter order. Applied once per finished COALESCED message, not per
/// contributing node — that is the unit Anthropic validates (spec §4.1).
fn hoist_thinking(blocks: Vec<Value>) -> Vec<Value> {
    let (thinking, rest): (Vec<Value>, Vec<Value>) = blocks
        .into_iter()
        .partition(|block| block.get("type").and_then(Value::as_str) == Some("thinking"));
    thinking.into_iter().chain(rest).collect()
}

/// Where `anthropic_content_blocks` is feeding its output — review-4 F4: an `Image` is valid
/// Anthropic wire content in a `user` message or inside `tool_result.content`, but NOT inside
/// `assistant` content — Anthropic's API rejects a base64 image block there, and
/// providers-crate.md §4.4 rules that a well-behaved provider never emits one in that position
/// anyway (an assistant only ever consumes images; it does not produce them). Before this fix
/// `anthropic_content_blocks` had no way to tell the two apart, so an `Assistant`-position
/// `Image` — reachable from an imported or hand-edited log, same as `Thinking` with no
/// signature — was embedded as a real base64 block, producing a wire-invalid request.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ContentPosition {
    /// `user` content, or the content nested inside a `tool_result` block — Anthropic accepts
    /// a real image at both.
    Resolvable,
    /// `assistant` content — an `Image` here is dropped and counted
    /// `image_dropped_unsupported`, the same counter (and the same reasoning) `openai_
    /// join_text` already uses for the OpenAI-compatible `assistant`/`tool` positions.
    Assistant,
}

/// Maps `content` into Anthropic content-block JSON, in ENCOUNTER order — dropping empty text
/// and unsigned thinking (counted). Thinking is not hoisted here; hoisting happens once per
/// finished coalesced message (`hoist_thinking`).
fn anthropic_content_blocks(
    content: &[ContentBlock],
    position: ContentPosition,
    diagnostics: &mut ShapingDiagnostics,
    blobs: &dyn BlobSource,
) -> Vec<Value> {
    let mut blocks = Vec::new();
    for block in content {
        match block {
            ContentBlock::Text { text } => {
                if !text.is_empty() {
                    blocks.push(json!({"type": "text", "text": text}));
                }
            }
            ContentBlock::Thinking {
                text,
                signature: Some(signature),
            } => {
                blocks.push(json!({
                    "type": "thinking",
                    "thinking": text,
                    "signature": signature,
                }));
            }
            ContentBlock::Thinking {
                signature: None, ..
            } => {
                diagnostics.thinking_dropped_unsigned += 1;
            }
            // Ruling B6 (protocol-amendments-gui.md §2.6): Anthropic accepts an image both in a
            // user message and inside `tool_result.content` — this one function feeds both
            // (`anthropic_node_blocks` below), so neither position needs a special case.
            // Dimensions are NOT sent; Anthropic derives them from the bytes itself.
            //
            // Cache note (Global Constraint 5): an image inside settled history is re-sent as
            // base64 on every request. The rolling breakpoint (marker 3 below, `shape_anthropic`)
            // covers it once the message falls outside the current step, so it is paid once per
            // session rather than once per turn — recorded here, not solved.
            ContentBlock::Image { .. } if position == ContentPosition::Assistant => {
                // Review-4 F4: Anthropic's wire has no `image` block inside `assistant`
                // content — sending one produces a wire-invalid request, not merely an
                // unwise one. Dropped and counted `image_dropped_unsupported`, unconditionally
                // (never `image_dropped_unresolved`: this is not about whether the bytes
                // exist, `user`/`tool_result` positions still resolve those normally).
                diagnostics.image_dropped_unsupported += 1;
            }
            ContentBlock::Image { hash, mime, .. } => match blobs.get(hash) {
                Some(bytes) => {
                    blocks.push(json!({
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": mime,
                            "data": bytes.as_str(),
                        },
                    }));
                }
                None => {
                    // The log says this block is model-visible; the blob table has no bytes for
                    // its hash. That is a database inconsistency, not an ordinary content drop
                    // (protocol-amendments-gui.md §2.6) — counted separately from
                    // `image_dropped_unsupported` so it is worth an alert on its own.
                    diagnostics.image_dropped_unresolved += 1;
                }
            },
        }
    }
    blocks
}

/// One node's wire role and the blocks it contributes, Anthropic dialect.
fn anthropic_node_blocks(
    body: &NodeBody,
    diagnostics: &mut ShapingDiagnostics,
    blobs: &dyn BlobSource,
) -> (&'static str, Vec<Value>) {
    match body {
        NodeBody::User { content } => (
            "user",
            anthropic_content_blocks(content, ContentPosition::Resolvable, diagnostics, blobs),
        ),
        NodeBody::ToolResult {
            call,
            content,
            is_error,
        } => {
            let inner =
                anthropic_content_blocks(content, ContentPosition::Resolvable, diagnostics, blobs);
            let block = json!({
                "type": "tool_result",
                "tool_use_id": call.as_str(),
                "content": inner,
                "is_error": is_error,
            });
            ("user", vec![block])
        }
        NodeBody::Assistant { content, calls } => {
            let mut blocks =
                anthropic_content_blocks(content, ContentPosition::Assistant, diagnostics, blobs);
            for call in calls {
                blocks.push(json!({
                    "type": "tool_use",
                    "id": call.id.as_str(),
                    "name": call.name,
                    "input": call.args,
                }));
            }
            ("assistant", blocks)
        }
    }
}

/// One coalesced Anthropic message under construction: its wire role, its content blocks in
/// order, and the highest `StepId` among the nodes that contributed to it (spec §4.1).
struct WorkingMessage {
    role: &'static str,
    blocks: Vec<Value>,
    max_step: StepId,
}

/// `ModelContext` → Anthropic Messages request body (spec §4.1). `blobs` resolves any
/// `ContentBlock::Image`'s hash to bytes (Ruling B6, protocol-amendments-gui.md §2.6) — an
/// argument like `ctx`/`params`, so shaping stays pure relative to its inputs and a fixture
/// `BlobSource` keeps this function's tests offline.
pub fn shape_anthropic(
    ctx: &ModelContext,
    params: &RequestParams,
    config: &ProviderConfig,
    blobs: &dyn BlobSource,
) -> Result<ShapedRequest, ProviderError> {
    if ctx.nodes().is_empty() {
        return Err(invalid_request(
            config,
            "context has no nodes; an empty `messages` array is not a valid request",
        ));
    }

    let mut diagnostics = ShapingDiagnostics::default();
    let mut body = serde_json::Map::new();

    let system_prompt = effective_system_prompt(ctx);
    if let Some(prompt) = system_prompt {
        body.insert(
            "system".to_string(),
            json!([{
                "type": "text",
                "text": prompt.0,
                "cache_control": {"type": "ephemeral"},
            }]),
        );
    }

    if !ctx.tools().is_empty() {
        let mut tools: Vec<Value> = ctx
            .tools()
            .iter()
            .map(|tool| {
                let ToolSchemaSnapshot {
                    name,
                    description,
                    input_schema,
                } = tool;
                json!({
                    "name": name,
                    "description": description,
                    "input_schema": input_schema,
                })
            })
            .collect();
        if let Some(last) = tools.last_mut() {
            last.as_object_mut()
                .expect("tool entries are objects")
                .insert("cache_control".to_string(), json!({"type": "ephemeral"}));
        }
        body.insert("tools".to_string(), Value::Array(tools));
    }

    // Coalesce nodes into messages, encounter order, no per-node thinking hoist yet.
    let mut messages: Vec<WorkingMessage> = Vec::new();
    for node in ctx.nodes() {
        let Some(step) = node_step(node) else {
            continue;
        };
        let (role, blocks) = anthropic_node_blocks(node.body(), &mut diagnostics, blobs);
        if blocks.is_empty() {
            // A message whose blocks all dropped is itself dropped; the coalescing rule is
            // re-applied naturally since we never pushed a message for it.
            continue;
        }
        if let Some(last) = messages.last_mut()
            && last.role == role
        {
            last.blocks.extend(blocks);
            last.max_step = last.max_step.max(step);
            continue;
        }
        messages.push(WorkingMessage {
            role,
            blocks,
            max_step: step,
        });
    }

    // Hoist thinking to the front of each finished coalesced message.
    for message in &mut messages {
        message.blocks = hoist_thinking(std::mem::take(&mut message.blocks));
    }

    // The rolling suffix breakpoint, at message granularity: the last message outside the
    // highest step present. Digested BEFORE any cache_control marker is written, so the digest
    // reflects only model-visible content, never this request's own instrumentation.
    let highest_step = messages.iter().map(|message| message.max_step).max();
    let digestable: Vec<DigestableMessage> = messages
        .iter()
        .map(|message| DigestableMessage {
            digest_input: json!({"role": message.role, "content": message.blocks}),
            max_step: message.max_step,
        })
        .collect();
    let msg_digests = message_digests(&digestable, highest_step);

    if let Some(highest_step) = highest_step
        && let Some(idx) = rolling_breakpoint_index(&digestable, highest_step)
        && let Some(last_block) = messages[idx].blocks.last_mut()
    {
        last_block
            .as_object_mut()
            .expect("content blocks are objects")
            .insert("cache_control".to_string(), json!({"type": "ephemeral"}));
    }

    let messages_json: Vec<Value> = messages
        .into_iter()
        .map(|message| json!({"role": message.role, "content": message.blocks}))
        .collect();
    body.insert("messages".to_string(), Value::Array(messages_json));

    body.insert("model".to_string(), json!(params.model));
    body.insert("max_tokens".to_string(), json!(params.max_output_tokens));
    if let Some(temperature) = params.temperature {
        body.insert("temperature".to_string(), json!(temperature));
    }
    if let Some(top_p) = params.top_p {
        body.insert("top_p".to_string(), json!(top_p));
    }
    if !params.stop_sequences.is_empty() {
        body.insert("stop_sequences".to_string(), json!(params.stop_sequences));
    }
    // `params.reasoning_effort` is deliberately NOT sent: this harness does not request extended
    // thinking from Anthropic at all yet, and asking for it needs signed thinking blocks carried
    // through tool use — the same blocks `anthropic_content_blocks` drops when unsigned. Until
    // that lands the field is ignored here, so these request bytes are the same with and without
    // it (`anthropic_ignores_reasoning_effort` pins this). Only `shape_openai` sends it.
    body.insert("stream".to_string(), json!(true));

    Ok(ShapedRequest {
        body: Value::Object(body),
        witness: build_witness(ctx, params, config, msg_digests),
        diagnostics,
    })
}

/// Joins `content`'s `Text` blocks with `"\n"`, dropping empty ones. Every `Thinking` block is
/// dropped and counted — the OpenAI-compatible wire has no representation for it.
fn openai_join_text(content: &[ContentBlock], diagnostics: &mut ShapingDiagnostics) -> String {
    let mut parts = Vec::new();
    for block in content {
        match block {
            ContentBlock::Text { text } => {
                if !text.is_empty() {
                    parts.push(text.clone());
                }
            }
            ContentBlock::Thinking { .. } => {
                diagnostics.thinking_dropped_unsupported += 1;
            }
            // Final (protocol-amendments-gui.md §2.6, spec §2.7 row 5): every OpenAI-compatible
            // position this function feeds — `user`, `assistant`, `tool` — is a plain string
            // here. The array-form `image_url` path for a `user` message that actually
            // contains an image lives in the message builder above, not in this join, so an
            // `Image` reaching this function is always dropped and counted, never rebuilt.
            ContentBlock::Image { .. } => {
                diagnostics.image_dropped_unsupported += 1;
            }
        }
    }
    parts.join("\n")
}

/// Builds one `user` message's OpenAI-compatible `content` value: the plain `String` this
/// dialect has always emitted when `content` carries no image — byte-for-byte, because most
/// local servers this dialect exists to reach (llama.cpp, vLLM, Ollama, LM Studio) accept only
/// that form (protocol-amendments-gui.md §2.6) — or an array of parts, in encounter order, the
/// moment `content` carries at least one `Image` block, resolved or not. Whether the message
/// gets the array form depends on the block being PRESENT, not on whether it resolves: an
/// unresolvable image still marks this a message that "actually contains an image" for the
/// purpose of this rule, and is dropped from the resulting array and counted separately.
fn openai_user_content(
    content: &[ContentBlock],
    diagnostics: &mut ShapingDiagnostics,
    blobs: &dyn BlobSource,
) -> Value {
    let has_image = content
        .iter()
        .any(|block| matches!(block, ContentBlock::Image { .. }));
    if !has_image {
        return json!(openai_join_text(content, diagnostics));
    }

    let mut parts = Vec::new();
    for block in content {
        match block {
            ContentBlock::Text { text } => {
                if !text.is_empty() {
                    parts.push(json!({"type": "text", "text": text}));
                }
            }
            ContentBlock::Thinking { .. } => {
                diagnostics.thinking_dropped_unsupported += 1;
            }
            ContentBlock::Image { hash, mime, .. } => match blobs.get(hash) {
                Some(bytes) => {
                    parts.push(json!({
                        "type": "image_url",
                        "image_url": {
                            "url": format!("data:{mime};base64,{}", bytes.as_str()),
                        },
                    }));
                }
                None => {
                    diagnostics.image_dropped_unresolved += 1;
                }
            },
        }
    }

    // Review-4 F5: `has_image` only asks whether `content` NAMED an image, not whether one
    // actually made it into `parts` — an unresolvable hash still took this branch, so a
    // message that was really just text (its only image dropped above) used to switch to the
    // array form anyway, down to `"content": []` when there was no text either. Falling back
    // to the plain string form here, in exactly this one failure case, restores the
    // byte-identical pre-image shape. Recomputed from `content` directly rather than calling
    // `openai_join_text` again: `Thinking`/`Image` were already counted once in the loop
    // above, and calling it again would double-count them.
    let has_image_url = parts
        .iter()
        .any(|part| part.get("type").and_then(Value::as_str) == Some("image_url"));
    if has_image_url {
        Value::Array(parts)
    } else {
        let text = content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text } if !text.is_empty() => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        json!(text)
    }
}

/// Splits an already-shaped OpenAI `content` value back into its plain text (the whole string,
/// or the joined `text` fields of an array's `"type": "text"` parts) and its non-text parts (in
/// this dialect, only `image_url`), in encounter order. The inverse half of
/// `merge_openai_content`'s job: two already-built messages, one combined text, every part kept.
fn openai_content_text_and_parts(content: &Value) -> (String, Vec<Value>) {
    match content {
        Value::String(text) => (text.clone(), Vec::new()),
        Value::Array(items) => {
            let mut text_pieces = Vec::new();
            let mut other = Vec::new();
            for item in items {
                if item.get("type").and_then(Value::as_str) == Some("text") {
                    if let Some(text) = item.get("text").and_then(Value::as_str) {
                        text_pieces.push(text.to_string());
                    }
                } else {
                    other.push(item.clone());
                }
            }
            (text_pieces.join("\n"), other)
        }
        // `shape_openai` only ever builds `content` as a `String` or an array of parts; nothing
        // else reaches this function.
        _ => (String::new(), Vec::new()),
    }
}

/// The coalescing merge (spec §2.6): joins two consecutive `user` nodes' already-shaped
/// `content` values into one. String ∥ string is BYTE-IDENTICAL to before this task — same
/// empty-side handling, same `"\n"` join — because that is the one shape every local server this
/// dialect exists to reach still gets (protocol-amendments-gui.md §2.6's regression this whole
/// ruling exists to prevent). The moment either side is an array, the result is always an array:
/// the combined text becomes one leading part (joined exactly as the string∥string case joins
/// it), and every image part from both sides follows, in surface order — existing message
/// first, then the new one.
fn merge_openai_content(existing: Value, new: Value) -> Value {
    if let (Value::String(existing_text), Value::String(new_text)) = (&existing, &new) {
        let merged = match (existing_text.is_empty(), new_text.is_empty()) {
            (true, _) => new_text.clone(),
            (false, true) => existing_text.clone(),
            (false, false) => format!("{existing_text}\n{new_text}"),
        };
        return json!(merged);
    }

    let (existing_text, existing_parts) = openai_content_text_and_parts(&existing);
    let (new_text, new_parts) = openai_content_text_and_parts(&new);
    let merged_text = match (existing_text.is_empty(), new_text.is_empty()) {
        (true, _) => new_text,
        (false, true) => existing_text,
        (false, false) => format!("{existing_text}\n{new_text}"),
    };

    // Review-4 F9: this is where the merge's interleaving guarantee is weaker than a single
    // message's. `openai_user_content` (the single-message path, above) walks `content` in
    // ENCOUNTER order and can interleave text and image parts however the log actually orders
    // them. This merge cannot: it has already reduced each side to one joined text string
    // plus a flat list of image parts (`openai_content_text_and_parts`), so all it can do is
    // put the one merged text part first and APPEND every image after it, existing side's
    // images before the new side's. A `[text, image, text, image]` node re-shaped through two
    // coalesced messages comes out as `[text+text, image, image]` — plan-sanctioned (spec
    // §2.6: the coalescing merge is defined in terms of joined text plus appended images, not
    // as a re-interleaving), but worth naming here since it is easy to mistake for a bug when
    // read next to `openai_user_content`'s own ordering.
    let mut parts = Vec::new();
    if !merged_text.is_empty() {
        parts.push(json!({"type": "text", "text": merged_text}));
    }
    parts.extend(existing_parts);
    parts.extend(new_parts);
    Value::Array(parts)
}

/// `ModelContext` → OpenAI-compatible chat-completions request body (spec §4.2). `blobs`
/// resolves any `ContentBlock::Image`'s hash to bytes (Ruling B6, protocol-amendments-gui.md
/// §2.6), the same seam `shape_anthropic` takes.
pub fn shape_openai(
    ctx: &ModelContext,
    params: &RequestParams,
    config: &ProviderConfig,
    blobs: &dyn BlobSource,
) -> Result<ShapedRequest, ProviderError> {
    if ctx.nodes().is_empty() {
        return Err(invalid_request(
            config,
            "context has no nodes; an empty `messages` array is not a valid request",
        ));
    }

    let mut diagnostics = ShapingDiagnostics::default();

    // `(message, Some(max_step))` for every history entry; `(system, None)` for the leading
    // system message, which is not part of the cacheable history and never enters
    // `message_digests`.
    let mut entries: Vec<(Value, Option<StepId>)> = Vec::new();

    let system_prompt = effective_system_prompt(ctx);
    if let Some(prompt) = system_prompt {
        entries.push((json!({"role": "system", "content": prompt.0}), None));
    }

    for node in ctx.nodes() {
        let Some(step) = node_step(node) else {
            continue;
        };
        match node.body() {
            NodeBody::User { content } => {
                let new_content = openai_user_content(content, &mut diagnostics, blobs);
                let coalesce = entries.last().is_some_and(|(value, _)| {
                    value.get("role").and_then(Value::as_str) == Some("user")
                });
                if coalesce {
                    if let Some((last_value, last_step)) = entries.last_mut() {
                        let existing_content = last_value["content"].take();
                        last_value["content"] = merge_openai_content(existing_content, new_content);
                        *last_step = Some(last_step.map_or(step, |s: StepId| s.max(step)));
                    }
                } else {
                    entries.push((json!({"role": "user", "content": new_content}), Some(step)));
                }
            }
            NodeBody::Assistant { content, calls } => {
                let text = openai_join_text(content, &mut diagnostics);
                if text.is_empty() && calls.is_empty() {
                    // Neither content nor tool calls survived: this node contributes no
                    // message at all (spec §4.2).
                    continue;
                }
                let mut message = serde_json::Map::new();
                message.insert("role".to_string(), json!("assistant"));
                // Tool calls with no text: `"content": null`, OpenAI's documented shape.
                // Never `""`.
                let content_value = if text.is_empty() {
                    Value::Null
                } else {
                    json!(text)
                };
                message.insert("content".to_string(), content_value);
                if !calls.is_empty() {
                    let tool_calls: Vec<Value> = calls
                        .iter()
                        .map(|call| {
                            let arguments = serde_json::to_string(&call.args).unwrap_or_default();
                            json!({
                                "id": call.id.as_str(),
                                "type": "function",
                                "function": {
                                    "name": call.name,
                                    "arguments": arguments,
                                },
                            })
                        })
                        .collect();
                    message.insert("tool_calls".to_string(), Value::Array(tool_calls));
                }
                entries.push((Value::Object(message), Some(step)));
            }
            NodeBody::ToolResult {
                call,
                content,
                is_error,
            } => {
                let mut text = openai_join_text(content, &mut diagnostics);
                if *is_error {
                    text = format!("Error: {text}");
                }
                entries.push((
                    json!({
                        "role": "tool",
                        "tool_call_id": call.as_str(),
                        "content": text,
                    }),
                    Some(step),
                ));
            }
        }
    }

    let digestable: Vec<DigestableMessage> = entries
        .iter()
        .filter_map(|(value, step)| {
            step.map(|step| DigestableMessage {
                digest_input: value.clone(),
                max_step: step,
            })
        })
        .collect();
    let highest_step = digestable.iter().map(|message| message.max_step).max();
    let msg_digests = message_digests(&digestable, highest_step);

    let messages: Vec<Value> = entries.into_iter().map(|(value, _)| value).collect();

    let mut body = serde_json::Map::new();
    body.insert("model".to_string(), json!(params.model));
    body.insert("messages".to_string(), Value::Array(messages));

    if !ctx.tools().is_empty() {
        let tools: Vec<Value> = ctx
            .tools()
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.input_schema,
                    },
                })
            })
            .collect();
        body.insert("tools".to_string(), Value::Array(tools));
    }

    // `max_tokens`, not `max_completion_tokens`: the latter is OpenAI's newer name (required by
    // their reasoning models) but is unrecognized by the servers this dialect exists to reach —
    // llama.cpp, vLLM, Ollama, LM Studio — which still take `max_tokens` (spec §4.2).
    body.insert("max_tokens".to_string(), json!(params.max_output_tokens));
    if let Some(temperature) = params.temperature {
        body.insert("temperature".to_string(), json!(temperature));
    }
    if let Some(top_p) = params.top_p {
        body.insert("top_p".to_string(), json!(top_p));
    }
    // `stop`, not Anthropic's `stop_sequences` — same reasoning as `max_tokens` above.
    if !params.stop_sequences.is_empty() {
        body.insert("stop".to_string(), json!(params.stop_sequences));
    }
    // `reasoning_effort`: the level NAME the model reported, as the top-level request field
    // Ollama's `/v1/chat/completions` takes (measured 2026-10-06 on `qwen3.8:27b-mlx`:
    // `"none"` turned thinking off, `"low"`/`"medium"`/`"xhigh"` kept it on) and OpenAI's own
    // chat-completions API names the same way. A request field, never prompt text — Codex sends
    // `reasoning: { effort }`, OpenCode maps one `reasoningEffort` per provider. `None` inserts
    // NOTHING, not a `null`: such a request is byte-identical to what this function produced
    // before the field existed (`an_openai_user_message_without_an_image_is_byte_identical_to_
    // today` is the golden).
    if let Some(effort) = &params.reasoning_effort {
        body.insert("reasoning_effort".to_string(), json!(effort));
    }
    body.insert("stream".to_string(), json!(true));
    body.insert("stream_options".to_string(), json!({"include_usage": true}));

    Ok(ShapedRequest {
        body: Value::Object(body),
        witness: build_witness(ctx, params, config, msg_digests),
        diagnostics,
    })
}
