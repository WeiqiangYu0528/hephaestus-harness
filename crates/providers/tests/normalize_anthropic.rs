//! Task 4 acceptance tests: Anthropic SSE → `ProviderEvent` (plan Task 4, spec §5.2, §8).

mod support;

use hephaestus_events::{ContentBlock, Delta, ErrorClass, StopReason, ToolCallId, ToolCallRef};
use hephaestus_providers::normalize::AnthropicNormalizer;
use hephaestus_providers::{
    BatchInvalidation, BlockKind, CacheObservation, ProviderError, ProviderEvent, Usage,
};
use support::{fixture, normalize_at_all_chunk_sizes};

/// Runs `AnthropicNormalizer` over `bytes` at every chunk size in `support::CHUNK_SIZES`,
/// asserting the sequence is chunk-invariant. Every fixture test goes through this.
fn normalize(bytes: &[u8]) -> Vec<Result<ProviderEvent, ProviderError>> {
    normalize_at_all_chunk_sizes(bytes, |r| {
        AnthropicNormalizer::new(r, "test-provider".to_string(), "fallback-model".to_string())
    })
}

/// Builds one SSE frame's bytes as text, for tests that construct a transcript in-line rather
/// than reading a fixture file.
fn frame(event: &str, data: &str) -> String {
    format!("event: {event}\ndata: {data}\n\n")
}

// ---------------------------------------------------------------------------------------
// 1. The worked example (spec §8) — the headline test.
// ---------------------------------------------------------------------------------------

#[test]
fn worked_example_matches_spec_section_8() {
    let bytes = fixture("anthropic/two_tools.sse");
    let events = normalize(&bytes);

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
// 2. The simplest complete stream.
// ---------------------------------------------------------------------------------------

#[test]
fn text_only_ends_with_end_turn() {
    let bytes = fixture("anthropic/text_only.sse");
    let events = normalize(&bytes);

    assert_eq!(events.len(), 5, "events: {events:?}");
    match events.last().unwrap() {
        Ok(ProviderEvent::Finished { stop_reason, .. }) => {
            assert_eq!(*stop_reason, StopReason::EndTurn)
        }
        other => panic!("expected Finished, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------
// 3. `ping` and unknown top-level events emit nothing.
// ---------------------------------------------------------------------------------------

#[test]
fn ping_and_unknown_events_emit_nothing() {
    let bytes = fixture("anthropic/two_tools.sse");
    let baseline = normalize(&bytes);

    // Insert an unrecognized top-level SSE event right after the first frame.
    let extra = frame(
        "server_tool_progress",
        r#"{"type":"server_tool_progress","progress":0.5}"#,
    );
    let insert_at = {
        let text = String::from_utf8(bytes.clone()).unwrap();
        text.find("\n\n").unwrap() + 2
    };
    let mut modified = bytes.clone();
    modified.splice(insert_at..insert_at, extra.into_bytes());

    let with_extra = normalize(&modified);
    assert_eq!(with_extra, baseline);
}

// ---------------------------------------------------------------------------------------
// 3b. A fields-only SSE frame (keepalive) is ignored (Task 4 review carry, fixed in sse.rs).
// ---------------------------------------------------------------------------------------

#[test]
fn fields_only_sse_frame_is_ignored() {
    let bytes = fixture("anthropic/two_tools.sse");
    let baseline = normalize(&bytes);

    // An `id:`-bearing keepalive with no `data:` line — unreachable on Anthropic's real wire,
    // but the framer must tolerate it identically in both dialects (spec §5.1's "id:/retry: are
    // ignored", extended to the whole-frame case).
    let keepalive = "id: heartbeat-1\n\n";
    let insert_at = {
        let text = String::from_utf8(bytes.clone()).unwrap();
        text.find("\n\n").unwrap() + 2
    };
    let mut modified = bytes.clone();
    modified.splice(insert_at..insert_at, keepalive.bytes());

    let with_keepalive = normalize(&modified);
    assert_eq!(with_keepalive, baseline);
}

// ---------------------------------------------------------------------------------------
// 4. An unknown content-block type is a hard error (spec §5.2's second asymmetry).
// ---------------------------------------------------------------------------------------

#[test]
fn unknown_content_block_type_is_internal_error() {
    let bytes = format!(
        "{}{}",
        frame(
            "message_start",
            r#"{"type":"message_start","message":{"model":"claude-x","usage":{"input_tokens":1}}}"#,
        ),
        frame(
            "content_block_start",
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"web_search_result"}}"#,
        ),
    )
    .into_bytes();

    let events = normalize(&bytes);
    assert_eq!(events.len(), 2, "events: {events:?}");
    assert!(matches!(
        events[0],
        Ok(ProviderEvent::MessageStarted { .. })
    ));
    match &events[1] {
        Err(e) => assert_eq!(e.class, ErrorClass::Internal),
        other => panic!("expected Err(Internal), got {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------
// 5. Usage merges `message_start` and `message_delta`.
// ---------------------------------------------------------------------------------------

#[test]
fn usage_merges_message_start_and_message_delta() {
    let bytes = fixture("anthropic/two_tools.sse");
    let events = normalize(&bytes);

    match events.last().unwrap() {
        Ok(ProviderEvent::Finished {
            usage: Some(usage), ..
        }) => {
            assert_eq!(
                usage.output, 94,
                "must come from message_delta, not the message_start placeholder"
            );
        }
        other => panic!("expected Finished with usage, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------
// 6. A non-zero `cache_read_input_tokens` is a hit.
// ---------------------------------------------------------------------------------------

#[test]
fn cache_hit_observation() {
    let bytes = fixture("anthropic/cache_hit.sse");
    let events = normalize(&bytes);

    match events.last().unwrap() {
        Ok(ProviderEvent::Finished { cache, .. }) => {
            assert_eq!(
                *cache,
                CacheObservation {
                    hit: true,
                    unreported: false
                }
            );
        }
        other => panic!("expected Finished, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------
// 7 & 8. pi's salvage hazard (spec §3.3).
// ---------------------------------------------------------------------------------------

#[test]
fn length_stop_invalidates_the_batch() {
    let bytes = fixture("anthropic/length_stop_mid_tool.sse");
    let events = normalize(&bytes);

    assert!(events.len() >= 3, "events: {events:?}");
    let tail = &events[events.len() - 3..];
    assert!(
        matches!(tail[0], Ok(ProviderEvent::ToolCallParsed { .. })),
        "tail[0]: {:?}",
        tail[0]
    );
    assert!(
        matches!(
            tail[1],
            Ok(ProviderEvent::ToolBatchInvalidated {
                reason: BatchInvalidation::LengthStop
            })
        ),
        "tail[1]: {:?}",
        tail[1]
    );
    match &tail[2] {
        Ok(ProviderEvent::Finished { stop_reason, .. }) => {
            assert_eq!(*stop_reason, StopReason::MaxTokens)
        }
        other => panic!("tail[2]: expected Finished(MaxTokens), got {other:?}"),
    }
}

#[test]
fn length_stop_without_tools_does_not_invalidate() {
    let bytes = fixture("anthropic/length_stop_mid_tool.sse");
    let text = String::from_utf8(bytes).unwrap();

    // Strip the tool_use block's three frames entirely, leaving message_start straight into
    // message_delta(max_tokens).
    let start = text.find("event: content_block_start").unwrap();
    let end = text.find("event: message_delta").unwrap();
    let stripped = format!("{}{}", &text[..start], &text[end..]);

    let events = normalize(stripped.as_bytes());

    for event in &events {
        assert!(
            !matches!(event, Ok(ProviderEvent::ToolBatchInvalidated { .. })),
            "no tool block was seen; must not invalidate. events: {events:?}"
        );
    }
    match events.last().unwrap() {
        Ok(ProviderEvent::Finished { stop_reason, .. }) => {
            assert_eq!(*stop_reason, StopReason::MaxTokens)
        }
        other => panic!("expected Finished(MaxTokens), got {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------
// 9. A mid-stream `error` event is terminal, and the iterator fuses.
// ---------------------------------------------------------------------------------------

#[test]
fn midstream_error_is_terminal_and_fused() {
    let bytes = fixture("anthropic/error_midstream.sse");
    let events = normalize(&bytes);

    match events.last().unwrap() {
        Err(e) => assert_eq!(e.class, ErrorClass::Overloaded),
        other => panic!("expected Err(Overloaded), got {other:?}"),
    }

    // Fusion, checked directly against one normalizer instance (not through the chunk-replay
    // harness, which stops at the first `None` anyway).
    let mut normalizer = AnthropicNormalizer::new(
        std::io::BufReader::new(&bytes[..]),
        "test-provider".to_string(),
        "fallback-model".to_string(),
    );
    let mut saw_err = false;
    for event in &mut normalizer {
        if event.is_err() {
            saw_err = true;
        }
    }
    assert!(saw_err, "the stream must yield an Err before ending");
    assert_eq!(normalizer.next(), None);
    assert_eq!(normalizer.next(), None);
}

// ---------------------------------------------------------------------------------------
// 10. A truncated stream is a transport error, never a silent end (spec §3.1).
// ---------------------------------------------------------------------------------------

#[test]
fn truncated_stream_is_transport_error() {
    let bytes = fixture("anthropic/two_tools.sse");
    let half = &bytes[..bytes.len() / 2];

    let events = normalize(half);
    match events.last().unwrap() {
        Err(e) => assert_eq!(e.class, ErrorClass::Transport),
        other => panic!("expected Err(Transport), got {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------
// 11. Tool arguments that never become valid JSON are a hard, named error.
// ---------------------------------------------------------------------------------------

#[test]
fn unparseable_tool_arguments_are_internal_error() {
    let bytes = format!(
        "{}{}{}{}",
        frame(
            "message_start",
            r#"{"type":"message_start","message":{"model":"claude-x","usage":{"input_tokens":1}}}"#,
        ),
        frame(
            "content_block_start",
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_bad","name":"read","input":{}}}"#,
        ),
        frame(
            "content_block_delta",
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\""}}"#,
        ),
        frame(
            "content_block_stop",
            r#"{"type":"content_block_stop","index":0}"#,
        ),
    )
    .into_bytes();

    let events = normalize(&bytes);
    match events.last().unwrap() {
        Err(e) => {
            assert_eq!(e.class, ErrorClass::Internal);
            assert!(
                e.message.contains("read"),
                "message must name the tool: {}",
                e.message
            );
        }
        other => panic!("expected Err(Internal), got {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------
// 12. `slot` counts tool blocks, not blocks (spec §3.2).
// ---------------------------------------------------------------------------------------

#[test]
fn slot_counts_tools_not_blocks() {
    let bytes = fixture("anthropic/two_tools.sse");
    let events = normalize(&bytes);

    let slots: Vec<(u32, u16)> = events
        .iter()
        .filter_map(|e| match e {
            Ok(ProviderEvent::ToolCallParsed { block, call }) => Some((*block, call.slot)),
            _ => None,
        })
        .collect();

    assert_eq!(slots, vec![(1, 0), (2, 1)]);
}

// ---------------------------------------------------------------------------------------
// 13. `BlockStarted { ToolUse }` and `ToolCallParsed` agree, over every fixture (spec §3.2).
// ---------------------------------------------------------------------------------------

#[test]
fn block_started_agrees_with_tool_call_parsed() {
    for name in [
        "two_tools",
        "length_stop_mid_tool",
        "cache_hit",
        "text_only",
        "thinking",
        "error_midstream",
    ] {
        let bytes = fixture(&format!("anthropic/{name}.sse"));
        let events = normalize(&bytes);

        let started: Vec<(ToolCallId, String)> = events
            .iter()
            .filter_map(|e| match e {
                Ok(ProviderEvent::BlockStarted {
                    kind: BlockKind::ToolUse { call, name },
                    ..
                }) => Some((call.clone(), name.clone())),
                _ => None,
            })
            .collect();
        let parsed: Vec<(ToolCallId, String)> = events
            .iter()
            .filter_map(|e| match e {
                Ok(ProviderEvent::ToolCallParsed { call, .. }) => {
                    Some((call.id.clone(), call.name.clone()))
                }
                _ => None,
            })
            .collect();

        assert_eq!(started, parsed, "mismatch in fixture {name}");
    }
}

// ---------------------------------------------------------------------------------------
// 14. A thinking block assembles its text and signature across fragments.
// ---------------------------------------------------------------------------------------

#[test]
fn thinking_block_assembles_with_signature() {
    let bytes = fixture("anthropic/thinking.sse");
    let events = normalize(&bytes);

    let thinking_block = events
        .iter()
        .find_map(|e| match e {
            Ok(ProviderEvent::BlockFinished { block: 0, content }) => Some(content.clone()),
            _ => None,
        })
        .expect("thinking block (block 0) should finish");

    assert_eq!(
        thinking_block,
        ContentBlock::Thinking {
            text: "Let me think about this.".to_string(),
            signature: Some("sig-part1sig-part2".to_string()),
        }
    );
}

// ---------------------------------------------------------------------------------------
// I4: the empty/keepalive-only-200 dialect divergence, pinned on the Anthropic side (spec
// §9.6 item 7). Anthropic's wire promises `message_stop` on every well-formed reply, so a
// connection that closes without ever sending one is ALWAYS `Err(Transport)` — never the
// polite "nothing to report" reading the OpenAI dialect gives the identical shape of bytes
// (`normalize_openai.rs`'s `empty_and_keepalive_only_200_yield_finished_with_no_message_started`).
// ---------------------------------------------------------------------------------------

#[test]
fn empty_and_keepalive_only_200_are_transport_errors() {
    // A truly empty body: the SSE reader hits EOF before a single frame, so `message_stop`
    // never arrives — the terminality contract's second consequence (spec §3.1).
    let empty_events = normalize(&[]);
    match empty_events.as_slice() {
        [Err(e)] => assert_eq!(
            e.class,
            ErrorClass::Transport,
            "empty body: {empty_events:?}"
        ),
        other => panic!("empty body: expected exactly one Err(Transport), got {other:?}"),
    }

    // A keepalive-only body: one fields-only frame (no `data:` line), ignored by the framer,
    // then EOF with `message_stop` still never seen — same outcome as truly empty.
    let keepalive_events = normalize(b"id: heartbeat-1\n\n");
    match keepalive_events.as_slice() {
        [Err(e)] => assert_eq!(
            e.class,
            ErrorClass::Transport,
            "keepalive-only body: {keepalive_events:?}"
        ),
        other => panic!("keepalive-only body: expected exactly one Err(Transport), got {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------
// T4.3 closure: three behaviors the review verified by reading the code (`json.is_empty()`,
// `map_wire_stop_reason`'s fallback arm, and the plain cache-miss shape) but no fixture or
// inline test ever exercised. One test each.
// ---------------------------------------------------------------------------------------

/// A `tool_use` block that opens and closes with NOT ONE `input_json_delta` — the tool takes
/// no arguments, so the server never sends a delta at all. `content_block_stop`'s
/// `json.is_empty()` branch must substitute `"{}"` rather than fail to parse an empty string.
#[test]
fn tool_use_with_no_deltas_parses_as_empty_object() {
    let bytes = format!(
        "{}{}{}",
        frame(
            "message_start",
            r#"{"type":"message_start","message":{"model":"claude-x","usage":{"input_tokens":1}}}"#,
        ),
        frame(
            "content_block_start",
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_noargs","name":"ping","input":{}}}"#,
        ),
        frame(
            "content_block_stop",
            r#"{"type":"content_block_stop","index":0}"#,
        ),
    )
    .into_bytes();

    let events = normalize(&bytes);
    let parsed = events
        .iter()
        .find_map(|e| match e {
            Ok(ProviderEvent::ToolCallParsed { call, .. }) => Some(call.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("expected a ToolCallParsed: {events:?}"));

    assert_eq!(parsed.args, serde_json::json!({}));
}

/// `map_wire_stop_reason`'s fallback arm (spec §5.4): `pause_turn` (server-side tools, never
/// requested in v1), any other string the table does not name, and a `null`/absent
/// `stop_reason` all map to `StopReason::Error` alike — none of the three had a test.
#[test]
fn unrecognized_stop_reasons_map_to_error() {
    let message_delta = |stop_reason: &str| {
        frame(
            "message_delta",
            &format!(
                r#"{{"type":"message_delta","delta":{{"stop_reason":{stop_reason},"stop_sequence":null}},"usage":{{"output_tokens":1}}}}"#
            ),
        )
    };

    // `stop_reason` present but unrecognized by the table.
    let cases: [(&str, String); 3] = [
        (
            "pause_turn (server-side tools)",
            "\"pause_turn\"".to_string(),
        ),
        (
            "an arbitrary unknown string",
            "\"safety_review\"".to_string(),
        ),
        ("stop_reason: null", "null".to_string()),
    ];

    for (label, stop_reason_json) in cases {
        let bytes = format!(
            "{}{}{}",
            frame(
                "message_start",
                r#"{"type":"message_start","message":{"model":"claude-x","usage":{"input_tokens":1}}}"#,
            ),
            message_delta(&stop_reason_json),
            frame("message_stop", r#"{"type":"message_stop"}"#),
        )
        .into_bytes();
        let events = normalize(&bytes);

        match events.last().unwrap() {
            Ok(ProviderEvent::Finished { stop_reason, .. }) => {
                assert_eq!(*stop_reason, StopReason::Error, "case: {label}")
            }
            other => panic!("case: {label}: expected Finished(Error), got {other:?}"),
        }
    }
}

/// The plain cache-miss shape: `cache_read_input_tokens == 0` and no error at all — distinct
/// from `cache_hit_observation`'s `hit: true` case. Anthropic always reports usage on
/// `message_start`, so a miss is `unreported: false`, never the OpenAI-style `unreported: true`.
#[test]
fn cache_miss_observation() {
    let bytes = fixture("anthropic/text_only.sse");
    let events = normalize(&bytes);

    match events.last().unwrap() {
        Ok(ProviderEvent::Finished { cache, .. }) => {
            assert_eq!(
                *cache,
                CacheObservation {
                    hit: false,
                    unreported: false
                }
            );
        }
        other => panic!("expected Finished, got {other:?}"),
    }
}
