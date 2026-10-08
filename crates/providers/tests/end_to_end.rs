//! Task 6 acceptance tests: the two `Provider` implementations, end to end, over a
//! `FixtureTransport` — no network, no `ureq` (spec §2.3, plan Task 6).

mod support;

use std::cell::RefCell;
use std::io::{BufRead, Cursor, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use hephaestus_events::{ContentBlock, Delta, ErrorClass, StopReason, ToolCallId, ToolCallRef};
use hephaestus_providers::{
    AnthropicProvider, BlockKind, CacheObservation, OpenAiProvider, Provider, ProviderConfig,
    ProviderError, ProviderEvent, RequestParams, Transport, Usage, into_terminal_stream,
};
use support::{FixtureBlobs, ctx_two_tool_turn, fixture};

fn params() -> RequestParams {
    RequestParams {
        model: "claude-sonnet-4-5-20250929".to_string(),
        max_output_tokens: 4096,
        temperature: None,
        top_p: None,
        stop_sequences: vec![],
        reasoning_effort: None,
    }
}

fn anthropic_config() -> ProviderConfig {
    ProviderConfig {
        name: "anthropic".to_string(),
        base_url: "https://api.anthropic.test".to_string(),
        api_key: "sk-ant-test".to_string(),
        extra_headers: vec![],
    }
}

fn openai_config() -> ProviderConfig {
    ProviderConfig {
        name: "openai-compat".to_string(),
        base_url: "https://openai-compat.test".to_string(),
        api_key: "sk-oai-test".to_string(),
        extra_headers: vec![],
    }
}

// ---------------------------------------------------------------------------------------
// FixtureTransport: records the url/headers/body it was given, returns fixture bytes.
// ---------------------------------------------------------------------------------------

#[derive(Debug)]
struct CapturedRequest {
    url: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

struct FixtureTransport {
    body: Vec<u8>,
    captured: RefCell<Option<CapturedRequest>>,
}

impl FixtureTransport {
    fn new(body: Vec<u8>) -> Self {
        FixtureTransport {
            body,
            captured: RefCell::new(None),
        }
    }

    fn record(
        &self,
        url: &str,
        headers: &[(&str, String)],
        body: &[u8],
    ) -> Result<Box<dyn BufRead + Send>, ProviderError> {
        *self.captured.borrow_mut() = Some(CapturedRequest {
            url: url.to_string(),
            headers: headers
                .iter()
                .map(|(name, value)| (name.to_string(), value.clone()))
                .collect(),
            body: body.to_vec(),
        });
        Ok(Box::new(Cursor::new(self.body.clone())))
    }
}

impl Transport for FixtureTransport {
    fn post_sse(
        &self,
        url: &str,
        headers: &[(&str, String)],
        body: &[u8],
        _provider: &str,
    ) -> Result<Box<dyn BufRead + Send>, ProviderError> {
        self.record(url, headers, body)
    }
}

// `Provider::new` takes `T` by value, but tests that must inspect a `FixtureTransport` after
// `stream()` has run need to keep it alive in the test's own scope. This blanket impl lets those
// tests pass `&transport` — `T = &FixtureTransport` — instead of moving it away.
impl Transport for &FixtureTransport {
    fn post_sse(
        &self,
        url: &str,
        headers: &[(&str, String)],
        body: &[u8],
        provider: &str,
    ) -> Result<Box<dyn BufRead + Send>, ProviderError> {
        (**self).post_sse(url, headers, body, provider)
    }
}

/// Always fails the request before any bytes are read — a connect failure or a 401.
struct FailingTransport {
    class: ErrorClass,
}

impl Transport for FailingTransport {
    fn post_sse(
        &self,
        _url: &str,
        _headers: &[(&str, String)],
        _body: &[u8],
        provider: &str,
    ) -> Result<Box<dyn BufRead + Send>, ProviderError> {
        Err(ProviderError {
            class: self.class,
            provider: provider.to_string(),
            message: "invalid api key".to_string(),
            status: Some(401),
            retry_after_ms: None,
        })
    }
}

/// A `BufRead` that flips `dropped` to `true` in its `Drop` impl, so a test can prove that
/// dropping the stream drops the transport's reader (spec §2.2: cancellation is `drop`).
struct DropSignalReader {
    inner: Cursor<Vec<u8>>,
    dropped: Arc<AtomicBool>,
}

impl Read for DropSignalReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}

impl BufRead for DropSignalReader {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        self.inner.fill_buf()
    }

    fn consume(&mut self, amt: usize) {
        self.inner.consume(amt)
    }
}

impl Drop for DropSignalReader {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

struct DropTrackingTransport {
    body: Vec<u8>,
    dropped: Arc<AtomicBool>,
}

impl Transport for &DropTrackingTransport {
    fn post_sse(
        &self,
        _url: &str,
        _headers: &[(&str, String)],
        _body: &[u8],
        _provider: &str,
    ) -> Result<Box<dyn BufRead + Send>, ProviderError> {
        Ok(Box::new(DropSignalReader {
            inner: Cursor::new(self.body.clone()),
            dropped: self.dropped.clone(),
        }))
    }
}

// ---------------------------------------------------------------------------------------
// 1. The worked example — the only test proving shape() and stream() compose.
// ---------------------------------------------------------------------------------------

#[test]
fn anthropic_end_to_end_worked_example() {
    let ctx = ctx_two_tool_turn();
    let transport = FixtureTransport::new(fixture("anthropic/two_tools.sse"));
    let provider = AnthropicProvider::new(anthropic_config(), &transport);

    let shaped = provider
        .shape(&ctx, &params(), &FixtureBlobs::empty())
        .expect("shape succeeds");

    // Task 3's shaping expectations for this context (see tests/shape.rs
    // `anthropic_coalesces_tool_results_into_one_user_message` /
    // `anthropic_assistant_tool_use_blocks_in_slot_order`), re-checked here on the bytes that
    // actually reach the transport, not merely on `shaped.body` in isolation.
    let events: Vec<Result<ProviderEvent, ProviderError>> =
        provider.stream(&shaped).expect("stream opens").collect();

    let captured = transport.captured.borrow();
    let captured = captured.as_ref().expect("transport was called");
    let sent: serde_json::Value =
        serde_json::from_slice(&captured.body).expect("captured body is valid JSON");
    assert_eq!(
        sent, shaped.body,
        "the bytes on the wire must be exactly the shaped body"
    );

    let messages = sent["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[1]["role"], "assistant");
    let assistant_blocks = messages[1]["content"].as_array().unwrap();
    assert_eq!(assistant_blocks[1]["type"], "tool_use");
    assert_eq!(assistant_blocks[1]["id"], "toolu_01ABCdef");
    assert_eq!(assistant_blocks[1]["name"], "read");
    assert_eq!(assistant_blocks[2]["type"], "tool_use");
    assert_eq!(assistant_blocks[2]["id"], "call_xyz");
    assert_eq!(assistant_blocks[2]["name"], "bash");
    assert_eq!(messages[2]["role"], "user");
    let results = messages[2]["content"].as_array().unwrap();
    assert_eq!(results[0]["tool_use_id"], "toolu_01ABCdef");
    assert_eq!(results[1]["tool_use_id"], "call_xyz");

    // spec §8's thirteen normalized events, verbatim (the fixture's own ids, `toolu_01A` /
    // `toolu_02B` — a recorded transcript, independent of `ctx_two_tool_turn`'s ids above).
    let read_id = ToolCallId::new("toolu_01A");
    let bash_id = ToolCallId::new("toolu_02B");
    let expected: Vec<Result<ProviderEvent, ProviderError>> = vec![
        Ok(ProviderEvent::MessageStarted {
            model: "claude-sonnet-4-5-20250929".to_string(),
        }),
        Ok(ProviderEvent::BlockStarted {
            block: 0,
            kind: BlockKind::Text,
        }),
        Ok(ProviderEvent::Delta {
            block: 0,
            delta: Delta::Text {
                text: "I'll read the test ".to_string(),
            },
        }),
        Ok(ProviderEvent::Delta {
            block: 0,
            delta: Delta::Text {
                text: "and run the suite.".to_string(),
            },
        }),
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::Text {
                text: "I'll read the test and run the suite.".to_string(),
            },
        }),
        Ok(ProviderEvent::BlockStarted {
            block: 1,
            kind: BlockKind::ToolUse {
                call: read_id.clone(),
                name: "read".to_string(),
            },
        }),
        Ok(ProviderEvent::Delta {
            block: 1,
            delta: Delta::ToolArgs {
                call: read_id.clone(),
                json_fragment: "{\"path\"".to_string(),
            },
        }),
        Ok(ProviderEvent::Delta {
            block: 1,
            delta: Delta::ToolArgs {
                call: read_id.clone(),
                json_fragment: ":\"tests/lib.rs\"}".to_string(),
            },
        }),
        Ok(ProviderEvent::ToolCallParsed {
            block: 1,
            call: ToolCallRef {
                id: read_id.clone(),
                slot: 0,
                name: "read".to_string(),
                args: serde_json::json!({"path": "tests/lib.rs"}),
            },
        }),
        Ok(ProviderEvent::BlockStarted {
            block: 2,
            kind: BlockKind::ToolUse {
                call: bash_id.clone(),
                name: "bash".to_string(),
            },
        }),
        Ok(ProviderEvent::Delta {
            block: 2,
            delta: Delta::ToolArgs {
                call: bash_id.clone(),
                json_fragment: "{\"cmd\":\"cargo test\"}".to_string(),
            },
        }),
        Ok(ProviderEvent::ToolCallParsed {
            block: 2,
            call: ToolCallRef {
                id: bash_id.clone(),
                slot: 1,
                name: "bash".to_string(),
                args: serde_json::json!({"cmd": "cargo test"}),
            },
        }),
        Ok(ProviderEvent::Finished {
            stop_reason: StopReason::ToolUse,
            usage: Some(Usage {
                input: 4211,
                output: 94,
                cache_read: 3968,
                cache_write: 0,
            }),
            cache: CacheObservation {
                hit: true,
                unreported: false,
            },
        }),
    ];

    assert_eq!(events, expected);
}

// ---------------------------------------------------------------------------------------
// 2 / 3. Endpoint + header shape for each dialect.
// ---------------------------------------------------------------------------------------

#[test]
fn anthropic_headers_and_url() {
    let ctx = ctx_two_tool_turn();
    let mut config = anthropic_config();
    // Overrides the crate's own `content-type` — proves `extra_headers` really is last.
    config.extra_headers = vec![(
        "content-type".to_string(),
        "application/json; charset=utf-8".to_string(),
    )];

    let transport = FixtureTransport::new(fixture("anthropic/text_only.sse"));
    let provider = AnthropicProvider::new(config, &transport);
    let shaped = provider
        .shape(&ctx, &params(), &FixtureBlobs::empty())
        .unwrap();
    let _events: Vec<_> = provider.stream(&shaped).unwrap().collect();

    let captured = transport.captured.borrow();
    let captured = captured.as_ref().expect("transport was called");

    assert!(
        captured.url.ends_with("/v1/messages"),
        "url was {}",
        captured.url
    );
    assert!(
        captured
            .headers
            .iter()
            .any(|(k, v)| k == "x-api-key" && v == "sk-ant-test")
    );
    assert!(
        captured
            .headers
            .iter()
            .any(|(k, v)| k == "anthropic-version" && v == "2023-06-01")
    );

    let last = captured.headers.last().expect("at least one header");
    assert_eq!(
        last,
        &(
            "content-type".to_string(),
            "application/json; charset=utf-8".to_string()
        ),
        "extra_headers must be appended LAST so they can override — headers were {:?}",
        captured.headers
    );
}

#[test]
fn openai_headers_and_url() {
    let ctx = ctx_two_tool_turn();
    let config = openai_config();

    let transport = FixtureTransport::new(fixture("openai/text_only.sse"));
    let provider = OpenAiProvider::new(config, &transport);
    let shaped = provider
        .shape(&ctx, &params(), &FixtureBlobs::empty())
        .unwrap();
    let _events: Vec<_> = provider.stream(&shaped).unwrap().collect();

    let captured = transport.captured.borrow();
    let captured = captured.as_ref().expect("transport was called");

    assert!(
        captured.url.ends_with("/v1/chat/completions"),
        "url was {}",
        captured.url
    );
    assert!(
        captured
            .headers
            .iter()
            .any(|(k, v)| k == "authorization" && v == "Bearer sk-oai-test")
    );
}

// ---------------------------------------------------------------------------------------
// 4. A pre-stream failure folds into a fused one-item stream.
// ---------------------------------------------------------------------------------------

#[test]
fn pre_stream_error_folds_into_a_one_item_stream() {
    let ctx = ctx_two_tool_turn();
    let provider = AnthropicProvider::new(
        anthropic_config(),
        FailingTransport {
            class: ErrorClass::Auth,
        },
    );
    let shaped = provider
        .shape(&ctx, &params(), &FixtureBlobs::empty())
        .unwrap();

    let result = provider.stream(&shaped);
    assert!(result.is_err(), "the transport failure must surface as Err");

    let mut stream = into_terminal_stream(result);
    match stream.next() {
        Some(Err(err)) => assert_eq!(err.class, ErrorClass::Auth),
        other => panic!("expected exactly one Err, got {other:?}"),
    }
    assert_eq!(
        stream.next(),
        None,
        "the folded stream must be fused after its one Err"
    );
}

// ---------------------------------------------------------------------------------------
// 5. Object safety — the property `core` depends on.
// ---------------------------------------------------------------------------------------

#[test]
fn provider_is_object_safe() {
    let anthropic_transport = FixtureTransport::new(Vec::new());
    let openai_transport = FixtureTransport::new(Vec::new());
    let _: Vec<Box<dyn Provider>> = vec![
        Box::new(AnthropicProvider::new(
            anthropic_config(),
            anthropic_transport,
        )),
        Box::new(OpenAiProvider::new(openai_config(), openai_transport)),
    ];
}

// ---------------------------------------------------------------------------------------
// 6. Dropping the stream mid-message is clean: no panic, and the reader is actually dropped.
// ---------------------------------------------------------------------------------------

#[test]
fn dropping_the_stream_mid_message_is_clean() {
    let ctx = ctx_two_tool_turn();
    let dropped = Arc::new(AtomicBool::new(false));
    let transport = DropTrackingTransport {
        body: fixture("anthropic/two_tools.sse"),
        dropped: dropped.clone(),
    };
    let provider = AnthropicProvider::new(anthropic_config(), &transport);
    let shaped = provider
        .shape(&ctx, &params(), &FixtureBlobs::empty())
        .unwrap();
    let mut stream = provider.stream(&shaped).unwrap();

    let first = stream.next().expect("first event");
    assert!(first.is_ok(), "unexpected error: {first:?}");
    let second = stream.next().expect("second event");
    assert!(second.is_ok(), "unexpected error: {second:?}");

    assert!(
        !dropped.load(Ordering::SeqCst),
        "the reader must still be alive mid-stream"
    );

    drop(stream);

    assert!(
        dropped.load(Ordering::SeqCst),
        "dropping the stream must drop the transport's reader (spec §2.2: cancellation is drop)"
    );
}

// ---------------------------------------------------------------------------------------
// 7. Both dialects, same context: byte-identical tool-call ids across the seam (GC3).
// ---------------------------------------------------------------------------------------

#[test]
fn both_dialects_over_the_same_context() {
    let ctx = ctx_two_tool_turn();

    let anthropic_transport = FixtureTransport::new(Vec::new());
    let openai_transport = FixtureTransport::new(Vec::new());
    let anthropic = AnthropicProvider::new(anthropic_config(), anthropic_transport);
    let openai = OpenAiProvider::new(openai_config(), openai_transport);

    let anthropic_shaped = anthropic
        .shape(&ctx, &params(), &FixtureBlobs::empty())
        .unwrap();
    let openai_shaped = openai
        .shape(&ctx, &params(), &FixtureBlobs::empty())
        .unwrap();

    let anthropic_ids = anthropic_tool_call_ids(&anthropic_shaped.body);
    let openai_ids = openai_tool_call_ids(&openai_shaped.body);

    let context_ids = vec!["toolu_01ABCdef".to_string(), "call_xyz".to_string()];
    assert_eq!(anthropic_ids, context_ids);
    assert_eq!(openai_ids, context_ids);
}

fn anthropic_tool_call_ids(body: &serde_json::Value) -> Vec<String> {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| message["content"].as_array().cloned().unwrap_or_default())
        .filter(|block| block["type"] == "tool_use")
        .map(|block| block["id"].as_str().unwrap().to_string())
        .collect()
}

fn openai_tool_call_ids(body: &serde_json::Value) -> Vec<String> {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| message["tool_calls"].as_array().cloned())
        .flatten()
        .map(|call| call["id"].as_str().unwrap().to_string())
        .collect()
}
