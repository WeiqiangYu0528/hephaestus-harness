//! `ModelContext` → wire request body, for both dialects (spec §4.1–§4.2).

use hephaestus_events::{ContentBlock, ModelContext, NodeBody, StepId};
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
}

impl ShapingDiagnostics {
    /// `true` when shaping discarded nothing.
    pub fn is_clean(&self) -> bool {
        self.thinking_dropped_unsigned == 0 && self.thinking_dropped_unsupported == 0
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
        Some(parts.join("; "))
    }
}

/// Builds the `PrefixWitness` for a request. Shared by both dialects so the witness stays
/// dialect-independent: two requests carrying the same context and params fingerprint
/// identically regardless of which wire shape carried them.
fn build_witness(ctx: &ModelContext, params: &RequestParams) -> PrefixWitness {
    let system_value = match ctx.system_prompt() {
        Some(prompt) => json!(prompt.0),
        None => Value::Null,
    };
    let tools_value = Value::Array(
        ctx.tools()
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "input_schema": tool.input_schema,
                })
            })
            .collect(),
    );
    let params_value = json!({
        "max_output_tokens": params.max_output_tokens,
        "temperature": params.temperature,
        "top_p": params.top_p,
        "stop_sequences": params.stop_sequences,
    });

    PrefixWitness {
        model: params.model.clone(),
        system_digest: digest_json(&system_value),
        tools_digest: digest_json(&tools_value),
        params_digest: digest_json(&params_value),
        replace_generation: ctx.replace_generation(),
    }
}

/// Maps `content` into Anthropic content-block JSON, dropping empty text and unsigned
/// thinking (counted), and placing any signed thinking block first — Anthropic requires
/// thinking to lead a message's content.
fn anthropic_content_blocks(
    content: &[ContentBlock],
    diagnostics: &mut ShapingDiagnostics,
) -> Vec<Value> {
    let mut thinking = Vec::new();
    let mut rest = Vec::new();
    for block in content {
        match block {
            ContentBlock::Text { text } => {
                if !text.is_empty() {
                    rest.push(json!({"type": "text", "text": text}));
                }
            }
            ContentBlock::Thinking {
                text,
                signature: Some(signature),
            } => {
                thinking.push(json!({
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
        }
    }
    thinking.extend(rest);
    thinking
}

/// One node's wire role and the blocks it contributes, Anthropic dialect.
fn anthropic_node_blocks(
    body: &NodeBody,
    diagnostics: &mut ShapingDiagnostics,
) -> (&'static str, Vec<Value>) {
    match body {
        NodeBody::User { content } => ("user", anthropic_content_blocks(content, diagnostics)),
        NodeBody::ToolResult {
            call,
            content,
            is_error,
        } => {
            let inner = anthropic_content_blocks(content, diagnostics);
            let block = json!({
                "type": "tool_result",
                "tool_use_id": call.as_str(),
                "content": inner,
                "is_error": is_error,
            });
            ("user", vec![block])
        }
        NodeBody::Assistant { content, calls } => {
            let mut blocks = anthropic_content_blocks(content, diagnostics);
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
/// order, and the originating `StepId` of each block (parallel to `blocks`), needed to place
/// the rolling breakpoint at block granularity.
struct WorkingMessage {
    role: &'static str,
    blocks: Vec<Value>,
    steps: Vec<StepId>,
}

/// `ModelContext` → Anthropic Messages request body (spec §4.1).
pub fn shape_anthropic(
    ctx: &ModelContext,
    params: &RequestParams,
    _config: &ProviderConfig,
) -> Result<ShapedRequest, ProviderError> {
    let mut diagnostics = ShapingDiagnostics::default();
    let mut body = serde_json::Map::new();

    if let Some(prompt) = ctx.system_prompt() {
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
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "input_schema": tool.input_schema,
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

    let mut messages: Vec<WorkingMessage> = Vec::new();
    for node in ctx.nodes() {
        let step = node
            .key()
            .step()
            .expect("context nodes always carry a step");
        let (role, blocks) = anthropic_node_blocks(node.body(), &mut diagnostics);
        if blocks.is_empty() {
            // A message whose blocks all dropped is itself dropped; the coalescing rule is
            // re-applied naturally since we never pushed a message for it.
            continue;
        }
        let steps = vec![step; blocks.len()];
        if let Some(last) = messages.last_mut()
            && last.role == role
        {
            last.blocks.extend(blocks);
            last.steps.extend(steps);
            continue;
        }
        messages.push(WorkingMessage {
            role,
            blocks,
            steps,
        });
    }

    // The rolling suffix breakpoint: the last content block whose originating node is not
    // part of the highest `StepId` present in `ctx.nodes()`.
    let highest_step = ctx
        .nodes()
        .iter()
        .filter_map(|node| node.key().step())
        .max();
    if let Some(highest_step) = highest_step {
        let mut target: Option<(usize, usize)> = None;
        for (message_index, message) in messages.iter().enumerate() {
            for (block_index, step) in message.steps.iter().enumerate() {
                if *step != highest_step {
                    target = Some((message_index, block_index));
                }
            }
        }
        if let Some((message_index, block_index)) = target {
            let block = &mut messages[message_index].blocks[block_index];
            block
                .as_object_mut()
                .expect("content blocks are objects")
                .insert("cache_control".to_string(), json!({"type": "ephemeral"}));
        }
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
    body.insert("stream".to_string(), json!(true));

    Ok(ShapedRequest {
        body: Value::Object(body),
        witness: build_witness(ctx, params),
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
        }
    }
    parts.join("\n")
}

/// `ModelContext` → OpenAI-compatible chat-completions request body (spec §4.2).
pub fn shape_openai(
    ctx: &ModelContext,
    params: &RequestParams,
    _config: &ProviderConfig,
) -> Result<ShapedRequest, ProviderError> {
    let mut diagnostics = ShapingDiagnostics::default();
    let mut messages: Vec<Value> = Vec::new();

    if let Some(prompt) = ctx.system_prompt() {
        messages.push(json!({"role": "system", "content": prompt.0}));
    }

    for node in ctx.nodes() {
        match node.body() {
            NodeBody::User { content } => {
                let text = openai_join_text(content, &mut diagnostics);
                let coalesced = messages
                    .last_mut()
                    .is_some_and(|last| last.get("role").and_then(Value::as_str) == Some("user"));
                if coalesced {
                    let last = messages.last_mut().expect("checked above");
                    let existing = last
                        .get("content")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let merged = match (existing.is_empty(), text.is_empty()) {
                        (true, _) => text,
                        (false, true) => existing,
                        (false, false) => format!("{existing}\n{text}"),
                    };
                    last["content"] = json!(merged);
                } else {
                    messages.push(json!({"role": "user", "content": text}));
                }
            }
            NodeBody::Assistant { content, calls } => {
                let text = openai_join_text(content, &mut diagnostics);
                let mut message = serde_json::Map::new();
                message.insert("role".to_string(), json!("assistant"));
                message.insert("content".to_string(), json!(text));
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
                messages.push(Value::Object(message));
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
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": call.as_str(),
                    "content": text,
                }));
            }
        }
    }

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

    body.insert("max_tokens".to_string(), json!(params.max_output_tokens));
    if let Some(temperature) = params.temperature {
        body.insert("temperature".to_string(), json!(temperature));
    }
    if let Some(top_p) = params.top_p {
        body.insert("top_p".to_string(), json!(top_p));
    }
    if !params.stop_sequences.is_empty() {
        body.insert("stop".to_string(), json!(params.stop_sequences));
    }
    body.insert("stream".to_string(), json!(true));
    body.insert("stream_options".to_string(), json!({"include_usage": true}));

    Ok(ShapedRequest {
        body: Value::Object(body),
        witness: build_witness(ctx, params),
        diagnostics,
    })
}
