//! Decode types for the Anthropic Messages SSE `data:` payload (spec §5.2).
//!
//! Internally tagged on `"type"`, snake_case. `#[serde(other)]` appears on `WireEvent` (the
//! top-level event enum) ONLY, so an unknown top-level SSE event is ignored (spec §5.2's first
//! asymmetry). `WireContentBlockStart` deliberately has NO catch-all variant: an unrecognized
//! content-block type (including `redacted_thinking`, which this crate does not implement) must
//! fail `serde_json::from_str` and surface as `ErrorClass::Internal` — ignoring it would
//! silently drop model output (spec §5.2's second asymmetry).
//!
//! No `deny_unknown_fields` anywhere (Global Constraint 12): providers add fields without
//! warning. Fields we do not use (`stop_sequence`, `message.id`, `message.role`, the initial
//! `text`/`thinking` echoed at `content_block_start`, `message_start`'s placeholder
//! `output_tokens`) are simply not declared.

use serde::Deserialize;

/// One decoded Anthropic Messages SSE frame body, dispatched on its `"type"` field.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum WireEvent {
    MessageStart {
        message: WireMessageStart,
    },
    ContentBlockStart {
        index: u32,
        content_block: WireContentBlockStart,
    },
    ContentBlockDelta {
        index: u32,
        delta: WireDelta,
    },
    ContentBlockStop {
        index: u32,
    },
    MessageDelta {
        delta: WireMessageDeltaBody,
        usage: WireUsageDelta,
    },
    MessageStop,
    Ping,
    /// The nested `error` object is not decoded here: classification reuses
    /// `classify::WireError::parse` directly on the frame's raw JSON, so the two error-body
    /// shapes (mid-stream SSE and an HTTP error response) share exactly one parser.
    Error,
    /// Catches any top-level event name this crate does not recognize (Anthropic has added
    /// several, e.g. `server_tool_progress`). A new *event* carries no content by itself, so
    /// ignoring it cannot drop model output — unlike an unknown content-block type, which does
    /// have no catch-all (see the module doc).
    #[serde(other)]
    Unknown,
}

/// `message_start.message`. Only the fields this crate uses.
#[derive(Deserialize)]
pub(crate) struct WireMessageStart {
    /// Absent only in malformed streams; `AnthropicNormalizer` falls back to the caller's
    /// `fallback_model` when this is `None`.
    pub model: Option<String>,
    pub usage: WireUsageStart,
}

/// `message_start.message.usage`. `output_tokens` is a placeholder here (always `1`) and
/// superseded by `message_delta`'s, so it is not declared (spec §5.2).
#[derive(Deserialize)]
pub(crate) struct WireUsageStart {
    pub input_tokens: u64,
    #[serde(default)]
    pub cache_creation_input_tokens: u64,
    #[serde(default)]
    pub cache_read_input_tokens: u64,
}

/// `content_block_start.content_block`, dispatched on `"type"`. No `#[serde(other)]`: see the
/// module doc.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum WireContentBlockStart {
    /// The echoed `"text": ""` field is not declared — it is always empty and carries nothing
    /// a `BlockStarted` notification needs.
    Text,
    /// The echoed `"thinking": ""` field is not declared, for the same reason.
    Thinking,
    ToolUse {
        id: String,
        name: String,
    },
}

/// `content_block_delta.delta`, dispatched on `"type"`.
///
/// Every variant is named for the wire's own `"..._delta"` tag value (`text_delta`,
/// `thinking_delta`, ...); the shared postfix is deliberate, not an oversight.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::enum_variant_names)]
pub(crate) enum WireDelta {
    TextDelta { text: String },
    ThinkingDelta { thinking: String },
    SignatureDelta { signature: String },
    InputJsonDelta { partial_json: String },
}

/// `message_delta.delta`. `stop_sequence` is not declared (unused).
#[derive(Deserialize)]
pub(crate) struct WireMessageDeltaBody {
    pub stop_reason: Option<String>,
}

/// `message_delta.usage`. The only frame carrying the FINAL `output_tokens` (spec §5.2).
#[derive(Deserialize)]
pub(crate) struct WireUsageDelta {
    pub output_tokens: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_start_falls_back_when_model_absent() {
        let json =
            r#"{"type":"message_start","message":{"id":"msg_1","usage":{"input_tokens":10}}}"#;
        let event: WireEvent = serde_json::from_str(json).unwrap();
        match event {
            WireEvent::MessageStart { message } => {
                assert_eq!(message.model, None);
                assert_eq!(message.usage.input_tokens, 10);
                assert_eq!(message.usage.cache_creation_input_tokens, 0);
                assert_eq!(message.usage.cache_read_input_tokens, 0);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn unknown_top_level_event_is_ignored() {
        let json = r#"{"type":"server_tool_progress","foo":"bar"}"#;
        let event: WireEvent = serde_json::from_str(json).unwrap();
        assert!(matches!(event, WireEvent::Unknown));
    }

    #[test]
    fn unknown_content_block_type_fails_to_parse() {
        let json = r#"{"type":"content_block_start","index":0,"content_block":{"type":"web_search_result"}}"#;
        let result: Result<WireEvent, _> = serde_json::from_str(json);
        assert!(result.is_err());
    }

    #[test]
    fn unknown_fields_are_ignored_everywhere() {
        let json = r#"{"type":"message_stop","totally_new_field":42}"#;
        let event: WireEvent = serde_json::from_str(json).unwrap();
        assert!(matches!(event, WireEvent::MessageStop));
    }
}
