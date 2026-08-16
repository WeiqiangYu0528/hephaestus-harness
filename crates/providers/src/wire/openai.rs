//! Decode types for the generic OpenAI-compatible chat-completions SSE `data:` payload
//! (spec §5.3).
//!
//! Unlike Anthropic (`wire/anthropic.rs`), this wire has no top-level `"type"` tag: every chunk
//! is the same JSON shape (`{"model":…,"choices":[…],"usage":…}`), so there is no analogous
//! "unknown top-level event" vs. "unknown content-block type" asymmetry to encode with
//! `#[serde(other)]` — every field this crate cares about is declared as `Option`/`Vec` with
//! `#[serde(default)]`, and an object with fields this crate does not use simply leaves them
//! undeserialized (standard serde behaviour for a struct with no `deny_unknown_fields`).
//!
//! No `deny_unknown_fields` anywhere (Global Constraint 12): providers add fields without
//! warning. Every field that could carry model output — `content`, `reasoning_content`,
//! `tool_calls`, `finish_reason`, `usage` — IS declared, so nothing content-bearing is silently
//! dropped; only bookkeeping fields this crate never reads (`id`, `object`, `created`, `type`)
//! are left undeclared.
//!
//! The legacy pre-`tool_calls` single-function API (`delta.function_call`) is out of scope: the
//! wire table (spec §5.3) only lists `delta.tool_calls`, and `Some("function_call")` appears
//! only as a `finish_reason` value in spec §5.4's table, kept for servers that still speak it.

use serde::Deserialize;

/// One decoded chat-completions SSE chunk.
#[derive(Deserialize)]
pub(crate) struct WireChunk {
    /// The model actually serving the request, echoed on (most) chunks. `MessageStarted` uses
    /// whichever chunk first carries `choices[0].delta.role`.
    #[serde(default)]
    pub model: Option<String>,
    /// Empty on the OpenAI-shaped final chunk that carries only `usage` (`include_usage`).
    #[serde(default)]
    pub choices: Vec<WireChoice>,
    /// Present only on the final chunk, and only because we always send
    /// `stream_options: {"include_usage": true}` (spec §4.2). Absent entirely on servers that
    /// don't honor that option — tolerance rule 4 (spec §5.3).
    #[serde(default)]
    pub usage: Option<WireUsage>,
}

/// `choices[0]`. v1 never requests `n > 1`, so only the first entry is read.
#[derive(Deserialize, Default)]
pub(crate) struct WireChoice {
    #[serde(default)]
    pub delta: WireDelta,
    #[serde(default)]
    pub finish_reason: Option<String>,
}

/// `choices[0].delta`.
#[derive(Deserialize, Default)]
pub(crate) struct WireDelta {
    /// Present (as `"assistant"`) only on the first chunk of a turn — the `MessageStarted`
    /// trigger (spec §5.3's wire table).
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    /// The DeepSeek/vLLM reasoning-model convention; absent on OpenAI proper.
    #[serde(default)]
    pub reasoning_content: Option<String>,
    #[serde(default)]
    pub tool_calls: Vec<WireToolCallDelta>,
}

/// One entry of `delta.tool_calls`. `index` and `id` are both `Option` because tolerance rule 2
/// (spec §5.3) exists precisely because some servers omit `index`.
#[derive(Deserialize)]
pub(crate) struct WireToolCallDelta {
    #[serde(default)]
    pub index: Option<u32>,
    /// Present only on the chunk that starts a new call, alongside `function.name`.
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub function: Option<WireFunctionDelta>,
}

#[derive(Deserialize, Default)]
pub(crate) struct WireFunctionDelta {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub arguments: Option<String>,
}

/// The final chunk's `usage` object.
#[derive(Deserialize)]
pub(crate) struct WireUsage {
    #[serde(default)]
    pub prompt_tokens: u64,
    #[serde(default)]
    pub completion_tokens: u64,
    /// Only OpenAI itself and cache-aware proxies (vLLM) send this. Tolerance rule 5
    /// (spec §5.3): `cache_write` has no wire counterpart on this dialect at all.
    #[serde(default)]
    pub prompt_tokens_details: Option<WirePromptTokensDetails>,
}

#[derive(Deserialize)]
pub(crate) struct WirePromptTokensDetails {
    #[serde(default)]
    pub cached_tokens: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_with_no_choices_and_usage_decodes() {
        let json = r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":2}}"#;
        let chunk: WireChunk = serde_json::from_str(json).unwrap();
        assert!(chunk.choices.is_empty());
        assert_eq!(chunk.usage.unwrap().prompt_tokens, 10);
    }

    #[test]
    fn unknown_fields_are_ignored_everywhere() {
        let json = r#"{"id":"x","object":"chat.completion.chunk","totally_new_field":42,"choices":[{"index":0,"delta":{"role":"assistant","content":"hi"},"finish_reason":null}]}"#;
        let chunk: WireChunk = serde_json::from_str(json).unwrap();
        assert_eq!(chunk.choices[0].delta.content.as_deref(), Some("hi"));
    }

    #[test]
    fn tool_call_delta_without_index_decodes() {
        let json = r#"{"choices":[{"delta":{"tool_calls":[{"id":"call_1","function":{"name":"read","arguments":""}}]}}]}"#;
        let chunk: WireChunk = serde_json::from_str(json).unwrap();
        let tc = &chunk.choices[0].delta.tool_calls[0];
        assert_eq!(tc.index, None);
        assert_eq!(tc.id.as_deref(), Some("call_1"));
    }
}
