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
//! `WireDelta` additionally carries `#[serde(flatten)] unknown: BTreeMap<String, Value>`. This
//! does not change production behaviour — `normalize/openai.rs::ingest_chunk` destructures
//! `WireDelta` with `..` and never reads `unknown` — but it makes an ever-declared-yet-unaliased
//! output field TEST-DETECTABLE rather than silently dropped: a fixture whose `delta` decodes
//! with a non-empty `unknown` map means either a new server field this crate has not modeled yet,
//! or a known field whose alias broke. `known_openai_fixtures_leave_no_unknown_delta_fields`
//! (this module's tests) is the coverage tripwire; the stream-side version of this diagnostic —
//! surfacing it live rather than only in fixture tests — is deferred (spec §10 Q4).
//!
//! The legacy pre-`tool_calls` single-function API (`delta.function_call`) is out of scope: the
//! wire table (spec §5.3) only lists `delta.tool_calls`, and `Some("function_call")` appears
//! only as a `finish_reason` value in spec §5.4's table, kept for servers that still speak it.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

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
    /// The DeepSeek/vLLM reasoning-model convention; absent on OpenAI proper. Tolerance rule 7
    /// (spec §5.3): Ollama sends the same content under the shorter name `reasoning` instead, so
    /// this field also accepts that spelling via `alias`. Verified empirically against a real
    /// Ollama `qwen3.8:27b-mlx` (2026-08-19 live probe) — before this alias, serde silently
    /// dropped `delta.reasoning` with no error, discarding the model's reasoning wholesale (27
    /// chunks lost in that probe). The alias is additive: either spelling decodes into this same
    /// field, so a server sending `reasoning_content` is unaffected.
    #[serde(default, alias = "reasoning")]
    pub reasoning_content: Option<String>,
    #[serde(default)]
    pub tool_calls: Vec<WireToolCallDelta>,
    /// Everything else `delta` carried that no field above claims — the unknown-field tripwire.
    /// Read only in this module's own `#[cfg(test)]` tests; production code
    /// (`normalize/openai.rs`) ignores it via an `unknown: _` destructure, so a plain (non-test)
    /// build sees it as unused — `dead_code` would otherwise fire on deliberately-provisioned,
    /// already-tested code rather than a real defect. See the module doc for why this field
    /// exists and what it does not do.
    #[allow(dead_code)]
    #[serde(flatten)]
    pub(crate) unknown: BTreeMap<String, Value>,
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

    /// The unknown-field tripwire (provider-wiring plan Task 1, test 2): a field this crate has
    /// never seen lands in `WireDelta::unknown`, and a KNOWN field — `reasoning`, the alias just
    /// added for tolerance rule 7 — must NOT land there. This is the empirical check the plan
    /// demands rather than assuming: `#[serde(flatten)]` alongside `#[serde(default, alias =
    /// "reasoning")]` on a sibling field could, in principle, have the flatten map win the
    /// field before the alias does. It does not: serde matches named/aliased fields first and
    /// only flattens what is left over.
    #[test]
    fn unknown_delta_field_is_captured() {
        let json = r#"{"choices":[{"delta":{"some_future":"x"}}]}"#;
        let chunk: WireChunk = serde_json::from_str(json).unwrap();
        let delta = &chunk.choices[0].delta;
        assert_eq!(
            delta.unknown.get("some_future"),
            Some(&serde_json::Value::String("x".to_string()))
        );
        assert!(
            !delta.unknown.contains_key("reasoning"),
            "a known/aliased field must never land in the flatten map: {:?}",
            delta.unknown
        );
    }

    /// The coverage half of the tripwire (test 3): every recorded fixture's `delta` must leave
    /// `unknown` empty. A non-empty `unknown` on a fixture we already claim to model means either
    /// the fixture drifted or this crate is silently no longer decoding a field it used to.
    #[test]
    fn known_openai_fixtures_leave_no_unknown_delta_fields() {
        let dir = format!("{}/tests/fixtures/openai", env!("CARGO_MANIFEST_DIR"));
        let mut checked = 0usize;
        for entry in std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("read_dir {dir}: {e}")) {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("sse") {
                continue;
            }
            let text = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            for line in text.lines() {
                let Some(data) = line.strip_prefix("data: ") else {
                    continue;
                };
                if data.trim() == "[DONE]" {
                    continue;
                }
                let Ok(chunk) = serde_json::from_str::<WireChunk>(data) else {
                    continue;
                };
                for choice in &chunk.choices {
                    assert!(
                        choice.delta.unknown.is_empty(),
                        "fixture {} left unknown delta fields: {:?}",
                        path.display(),
                        choice.delta.unknown
                    );
                    checked += 1;
                }
            }
        }
        assert!(
            checked > 0,
            "expected to check at least one delta across {dir}/*.sse"
        );
    }
}
