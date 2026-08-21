//! Task 5 acceptance tests: generic OpenAI-compatible SSE → `ProviderEvent` (plan Task 5,
//! spec §5.3). The six tolerance rules named in `src/normalize/openai.rs` each get a numbered
//! test here, matching the plan's list one-to-one.

mod support;

use hephaestus_events::{ContentBlock, Delta, ErrorClass, StopReason, ToolCallId, ToolCallRef};
use hephaestus_providers::normalize::OpenAiNormalizer;
use hephaestus_providers::{
    BatchInvalidation, BlockKind, CacheObservation, ProviderError, ProviderEvent, Usage,
};
use support::{fixture, normalize_at_all_chunk_sizes};

/// Runs `OpenAiNormalizer` over `bytes` at every chunk size in `support::CHUNK_SIZES`, asserting
/// the sequence is chunk-invariant. Every fixture test goes through this.
fn normalize(bytes: &[u8]) -> Vec<Result<ProviderEvent, ProviderError>> {
    normalize_at_all_chunk_sizes(bytes, |r| {
        OpenAiNormalizer::new(r, "test-provider".to_string(), "fallback-model".to_string())
    })
}

/// Builds one bare (no `event:` name) SSE `data:` frame's bytes — this dialect's own wire never
/// sends an `event:` name at all.
fn frame(data: &str) -> String {
    format!("data: {data}\n\n")
}

// ---------------------------------------------------------------------------------------
// 1. The simplest complete stream.
// ---------------------------------------------------------------------------------------

#[test]
fn text_only_end_turn_with_usage() {
    let bytes = fixture("openai/text_only.sse");
    let events = normalize(&bytes);

    let expected: Vec<Result<ProviderEvent, ProviderError>> = vec![
        Ok(ProviderEvent::MessageStarted {
            model: "gpt-4o-mini".to_string(),
        }),
        Ok(ProviderEvent::BlockStarted {
            block: 0,
            kind: BlockKind::Text,
        }),
        Ok(ProviderEvent::Delta {
            block: 0,
            delta: Delta::Text {
                text: "All tests pass.".to_string(),
            },
        }),
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::Text {
                text: "All tests pass.".to_string(),
            },
        }),
        Ok(ProviderEvent::Finished {
            stop_reason: StopReason::EndTurn,
            usage: Some(Usage {
                input: 512,
                output: 6,
                cache_read: 0,
                cache_write: 0,
            }),
            cache: CacheObservation {
                hit: false,
                unreported: false,
            },
        }),
    ];

    assert_eq!(events, expected);
}

// ---------------------------------------------------------------------------------------
// 2. Tool-call arguments reassemble across chunks, and args is the parsed object.
// ---------------------------------------------------------------------------------------

#[test]
fn tool_call_arguments_reassemble_across_chunks() {
    let bytes = fixture("openai/tool_calls.sse");
    let events = normalize(&bytes);

    let read_id = ToolCallId::new("call_ABC123");
    let bash_id = ToolCallId::new("call_XYZ789");

    let expected: Vec<Result<ProviderEvent, ProviderError>> = vec![
        Ok(ProviderEvent::MessageStarted {
            model: "gpt-4o-mini".to_string(),
        }),
        Ok(ProviderEvent::BlockStarted {
            block: 0,
            kind: BlockKind::Text,
        }),
        Ok(ProviderEvent::Delta {
            block: 0,
            delta: Delta::Text {
                text: "Let me check the code.".to_string(),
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
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::Text {
                text: "Let me check the code.".to_string(),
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
                input: 400,
                output: 40,
                cache_read: 0,
                cache_write: 0,
            }),
            cache: CacheObservation {
                hit: false,
                unreported: false,
            },
        }),
    ];

    assert_eq!(events, expected);
}

// ---------------------------------------------------------------------------------------
// 3. Tolerance rule 2's fallback: no `index` on the wire, correlate on `id` instead.
// ---------------------------------------------------------------------------------------

#[test]
fn tool_calls_without_index_correlate_by_id() {
    let with_index = normalize(&fixture("openai/tool_calls.sse"));
    let without_index = normalize(&fixture("openai/tool_calls_no_index.sse"));
    assert_eq!(without_index, with_index);
}

// ---------------------------------------------------------------------------------------
// 4. Tolerance rule 3, both branches: a missing `finish_reason` is not a failure.
// ---------------------------------------------------------------------------------------

#[test]
fn missing_finish_reason_is_end_turn() {
    let bytes = fixture("openai/no_usage_no_finish.sse");
    let events = normalize(&bytes);

    match events.last().unwrap() {
        Ok(ProviderEvent::Finished { stop_reason, .. }) => {
            assert_eq!(*stop_reason, StopReason::EndTurn)
        }
        other => panic!("expected Finished(EndTurn), got {other:?}"),
    }
}

#[test]
fn missing_finish_reason_with_tools_is_tool_use() {
    // A tool call that never gets a `finish_reason` chunk at all — the stream just ends
    // (clean EOF, no `[DONE]`) right after the argument fragment. No dedicated fixture file:
    // this is the one case the plan's 7-fixture table doesn't name, built inline like Task 4's
    // `length_stop_without_tools_does_not_invalidate` built its variant in-test.
    let bytes = format!(
        "{}{}{}",
        frame(r#"{"choices":[{"index":0,"delta":{"role":"assistant"},"finish_reason":null}]}"#),
        frame(
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_NOFIN","function":{"name":"bash","arguments":""}}]},"finish_reason":null}]}"#
        ),
        frame(
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"cmd\":\"cargo test\"}"}}]},"finish_reason":null}]}"#
        ),
    )
    .into_bytes();

    let events = normalize(&bytes);
    match events.last().unwrap() {
        Ok(ProviderEvent::Finished { stop_reason, .. }) => {
            assert_eq!(*stop_reason, StopReason::ToolUse)
        }
        other => panic!("expected Finished(ToolUse), got {other:?}"),
    }
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Ok(ProviderEvent::ToolCallParsed { .. }))),
        "events: {events:?}"
    );
}

// ---------------------------------------------------------------------------------------
// 5. Tolerance rule 4: a missing `usage` is `None`, and the cache is unmeasured, not missed.
// ---------------------------------------------------------------------------------------

#[test]
fn missing_usage_is_none_and_unreported() {
    let bytes = fixture("openai/no_usage_no_finish.sse");
    let events = normalize(&bytes);

    match events.last().unwrap() {
        Ok(ProviderEvent::Finished { usage, cache, .. }) => {
            assert_eq!(*usage, None);
            assert_eq!(
                *cache,
                CacheObservation {
                    hit: false,
                    unreported: true
                }
            );
        }
        other => panic!("expected Finished, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------
// 6. Spec §5.4's override: `finish_reason: "stop"` alongside tool calls is `ToolUse`.
// ---------------------------------------------------------------------------------------

#[test]
fn stop_with_tool_calls_is_normalized_to_tool_use() {
    // Without this override, `core` would end the turn on the wire-literal `EndTurn` while a
    // tool call sat dispatched and unanswered, and `validate()` would reject the log as
    // `LogViolation::UnansweredCall` (spec §5.4).
    let bytes = fixture("openai/stop_with_tool_calls.sse");
    let events = normalize(&bytes);

    match events.last().unwrap() {
        Ok(ProviderEvent::Finished { stop_reason, .. }) => {
            assert_eq!(*stop_reason, StopReason::ToolUse)
        }
        other => panic!("expected Finished(ToolUse), got {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------
// 7. pi's salvage hazard, shared with Task 4 (spec §3.3): `length` with tools invalidates.
// ---------------------------------------------------------------------------------------

#[test]
fn length_with_tools_invalidates_the_batch() {
    let bytes = format!(
        "{}{}{}{}",
        frame(r#"{"choices":[{"index":0,"delta":{"role":"assistant"},"finish_reason":null}]}"#),
        frame(
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_LEN1","function":{"name":"bash","arguments":""}}]},"finish_reason":null}]}"#
        ),
        frame(
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"cmd\":\"cargo test --all\"}"}}]},"finish_reason":null}]}"#
        ),
        frame(r#"{"choices":[{"index":0,"delta":{},"finish_reason":"length"}]}"#),
    )
    .into_bytes();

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

// ---------------------------------------------------------------------------------------
// 8. Tolerance rule 5: `cache_read` from `prompt_tokens_details.cached_tokens`, `cache_write`
//    always 0.
// ---------------------------------------------------------------------------------------

#[test]
fn cached_tokens_become_cache_read_and_cache_write_stays_zero() {
    let bytes = fixture("openai/cached_tokens.sse");
    let events = normalize(&bytes);

    match events.last().unwrap() {
        Ok(ProviderEvent::Finished { usage, cache, .. }) => {
            let usage = usage.expect("usage present");
            assert_eq!(usage.cache_read, 3968);
            assert_eq!(usage.cache_write, 0, "no wire counterpart on this dialect");
            assert!(cache.hit);
        }
        other => panic!("expected Finished, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------
// 9. `delta.reasoning_content` (DeepSeek/vLLM) becomes `Delta::Thinking`.
// ---------------------------------------------------------------------------------------

#[test]
fn reasoning_content_becomes_thinking_delta() {
    let bytes = fixture("openai/reasoning_content.sse");
    let events = normalize(&bytes);

    let thinking_deltas: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            Ok(ProviderEvent::Delta {
                block: 1,
                delta: Delta::Thinking { text },
            }) => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        thinking_deltas,
        vec![
            "Let me think about this.".to_string(),
            " The tests should pass now.".to_string(),
        ]
    );

    let thinking_block = events
        .iter()
        .find_map(|e| match e {
            Ok(ProviderEvent::BlockFinished { block: 1, content }) => Some(content.clone()),
            _ => None,
        })
        .expect("thinking block (block 1) should finish");
    assert_eq!(
        thinking_block,
        ContentBlock::Thinking {
            text: "Let me think about this. The tests should pass now.".to_string(),
            signature: None,
        }
    );

    // Rule 1 (spec §5.3): text is pinned to block 0 regardless of arriving AFTER reasoning.
    assert!(events.iter().any(|e| matches!(
        e,
        Ok(ProviderEvent::BlockStarted {
            block: 0,
            kind: BlockKind::Text
        })
    )));
}

// ---------------------------------------------------------------------------------------
// 9b. Tolerance rule 7: `delta.reasoning` (Ollama) also becomes `Delta::Thinking` — the alias
// is additive, not a replacement for `reasoning_content` (test 9 above stays green unmodified).
// ---------------------------------------------------------------------------------------

#[test]
fn reasoning_alias_becomes_thinking_delta() {
    let bytes = fixture("openai/reasoning_alias.sse");
    let events = normalize(&bytes);

    let thinking_deltas: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            Ok(ProviderEvent::Delta {
                block: 1,
                delta: Delta::Thinking { text },
            }) => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        thinking_deltas,
        vec![
            "Let me think about this.".to_string(),
            " The tests should pass now.".to_string(),
        ]
    );

    let thinking_block = events
        .iter()
        .find_map(|e| match e {
            Ok(ProviderEvent::BlockFinished { block: 1, content }) => Some(content.clone()),
            _ => None,
        })
        .expect("thinking block (block 1) should finish");
    assert_eq!(
        thinking_block,
        ContentBlock::Thinking {
            text: "Let me think about this. The tests should pass now.".to_string(),
            signature: None,
        }
    );

    assert!(events.iter().any(|e| matches!(
        e,
        Ok(ProviderEvent::BlockStarted {
            block: 0,
            kind: BlockKind::Text
        })
    )));
}

// ---------------------------------------------------------------------------------------
// 10. Tolerance rule 6: trailing `[DONE]` is optional, and anything after it is ignored.
// ---------------------------------------------------------------------------------------

#[test]
fn done_is_optional_and_trailing_data_ignored() {
    let bytes = fixture("openai/text_only.sse");
    let baseline = normalize(&bytes);

    let text = String::from_utf8(bytes.clone()).unwrap();

    // (a) DONE is optional.
    let without_done = text.replace("data: [DONE]\n\n", "");
    assert_eq!(
        normalize(without_done.as_bytes()),
        baseline,
        "DONE must be optional"
    );

    // (b) anything after DONE is ignored.
    let with_trailing_garbage = format!(
        "{text}{}",
        frame(r#"{"choices":[{"delta":{"content":"should never appear"}}]}"#)
    );
    assert_eq!(
        normalize(with_trailing_garbage.as_bytes()),
        baseline,
        "trailing data after DONE must be ignored"
    );
}

// ---------------------------------------------------------------------------------------
// 11. Tolerance rule 1: blocks are synthesized — text is 0, tools are 1..
// ---------------------------------------------------------------------------------------

#[test]
fn blocks_are_synthesized_text_zero_tools_from_one() {
    let bytes = fixture("openai/tool_calls.sse");
    let events = normalize(&bytes);

    assert!(events.iter().any(|e| matches!(
        e,
        Ok(ProviderEvent::BlockStarted {
            block: 0,
            kind: BlockKind::Text
        })
    )));

    let tool_blocks: Vec<u32> = events
        .iter()
        .filter_map(|e| match e {
            Ok(ProviderEvent::BlockStarted {
                block,
                kind: BlockKind::ToolUse { .. },
            }) => Some(*block),
            _ => None,
        })
        .collect();
    assert_eq!(tool_blocks, vec![1, 2], "tool calls must start at block 1");
}

// ---------------------------------------------------------------------------------------
// T5.5 closure: block numbering when thinking AND tools both appear in the same stream.
// `next_block` is one running `1..` counter shared by reasoning and tool calls (rule 1), so
// test 11 above (tools alone, starting at block 1) only pins the number when nothing else
// claims the counter first. This is the combination: with a reasoning block opened before any
// tool call, the tool call must start at block 2, not block 1.
// ---------------------------------------------------------------------------------------

#[test]
fn reasoning_then_tool_call_share_the_running_counter() {
    let bytes = format!(
        "{}{}{}{}{}",
        frame(r#"{"model":"test-model","choices":[{"delta":{"role":"assistant"}}]}"#),
        frame(r#"{"choices":[{"delta":{"reasoning_content":"thinking first"}}]}"#),
        frame(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"read","arguments":""}}]}}]}"#
        ),
        frame(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{}"}}]}}]}"#
        ),
        frame(
            r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":1,"completion_tokens":1}}"#
        ),
    )
    .into_bytes();

    let events = normalize(&bytes);

    assert!(
        events.iter().any(|e| matches!(
            e,
            Ok(ProviderEvent::BlockStarted {
                block: 1,
                kind: BlockKind::Thinking
            })
        )),
        "reasoning must claim block 1: {events:?}"
    );
    assert!(
        events.iter().any(|e| matches!(
            e,
            Ok(ProviderEvent::BlockStarted {
                block: 2,
                kind: BlockKind::ToolUse { .. }
            })
        )),
        "tool call must start at block 2, after reasoning claimed block 1: {events:?}"
    );
}

// ---------------------------------------------------------------------------------------
// 12. `slot` counts tools, not blocks (spec §3.2) — mirrors Task 4's test 12.
// ---------------------------------------------------------------------------------------

#[test]
fn slot_counts_tools_not_blocks() {
    let bytes = fixture("openai/tool_calls.sse");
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
// 13. `BlockStarted { ToolUse }` and `ToolCallParsed` agree — mirrors Task 4's test 13.
// ---------------------------------------------------------------------------------------

#[test]
fn block_started_agrees_with_tool_call_parsed() {
    for name in [
        "text_only",
        "tool_calls",
        "no_usage_no_finish",
        "tool_calls_no_index",
        "stop_with_tool_calls",
        "cached_tokens",
        "reasoning_content",
    ] {
        let bytes = fixture(&format!("openai/{name}.sse"));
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
// 14. A truncated stream is a transport error — tolerance rule 3 must NOT swallow this.
// ---------------------------------------------------------------------------------------

#[test]
fn truncated_stream_is_transport_error() {
    // Bounds the accepted limitation (spec §9.6): a MID-FRAME connection drop is always
    // `Transport`, never read as a polite `finish_reason`-less end.
    let bytes = fixture("openai/tool_calls.sse");
    let half = &bytes[..bytes.len() / 2];

    let events = normalize(half);
    match events.last().unwrap() {
        Err(e) => assert_eq!(e.class, ErrorClass::Transport),
        other => panic!("expected Err(Transport), got {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------
// 15. An HTTP-error-shaped body instead of a real stream is classified, never `Truncated`.
// ---------------------------------------------------------------------------------------

#[test]
fn http_error_body_instead_of_sse_is_classified() {
    // Some OpenAI-compatible proxies negotiate `content-type: text/event-stream` and then fail
    // before ever picking an `event:` name, so the error rides in as a bare `data:` frame whose
    // JSON has a top-level `"error"` key and no `event:` label at all — the "non-SSE error body"
    // case (shared with Task 4's `event: error` handling, spec §5.6).
    let bytes = frame(
        r#"{"error":{"message":"the model `bad-model` does not exist","type":"invalid_request_error","code":"model_not_found"}}"#,
    )
    .into_bytes();

    let events = normalize(&bytes);
    match events.last().unwrap() {
        Err(e) => {
            assert_eq!(e.class, ErrorClass::InvalidRequest);
            assert!(e.message.contains("bad-model"), "message: {}", e.message);
        }
        other => panic!("expected Err(InvalidRequest), got {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------
// Malformed tool arguments are a hard, named error — mirrors Task 4's test 11. This is the
// terminality-contract regression suite (spec §3.1): a parse failure discovered while closing
// one tool call must not let ANY further `Ok` slip in behind the `Err` it queues, whether that
// close is triggered by the next call starting (case A/F) or by the stream's true end (case B).
// ---------------------------------------------------------------------------------------

#[test]
fn unparseable_tool_arguments_next_call_starts_is_internal_error() {
    // Case A/F: `call_BAD`'s arguments never become valid JSON. It is only ever finalized when
    // `call_GOOD` starts (`open_tool_call`'s "the next one starting closes the previous one"
    // rule) — so the failure surfaces from INSIDE the handling of `call_GOOD`'s opening chunk,
    // not between two top-level loop iterations. Before the fix, `open_tool_call` pushed
    // `call_GOOD`'s `BlockStarted` (and a later `Delta`) right behind the `Err` it had just
    // queued for `call_BAD` — exactly the §3.1 violation this test exists to catch.
    let bytes = format!(
        "{}{}{}",
        frame(r#"{"choices":[{"index":0,"delta":{"role":"assistant"},"finish_reason":null}]}"#),
        frame(
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_BAD","function":{"name":"bash","arguments":"{\"cmd\":"}}]},"finish_reason":null}]}"#
        ),
        frame(
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":1,"id":"call_GOOD","function":{"name":"read","arguments":"{}"}}]},"finish_reason":null}]}"#
        ),
    )
    .into_bytes();

    let events = normalize(&bytes);
    match events.last().unwrap() {
        Err(e) => {
            assert_eq!(e.class, ErrorClass::Internal);
            assert!(e.message.contains("bash"), "message: {}", e.message);
        }
        other => panic!("expected Err(Internal), got {other:?}"),
    }
    assert!(
        !events.iter().any(|e| matches!(
            e,
            Ok(ProviderEvent::BlockStarted {
                kind: BlockKind::ToolUse { name, .. },
                ..
            }) if name == "read"
        )),
        "call_GOOD must never have been opened once call_BAD's close failed: {events:?}"
    );

    // Fusion, checked directly against one normalizer instance (not through the chunk-replay
    // harness), mirroring Task 4's `midstream_error_is_terminal_and_fused`.
    let mut normalizer = OpenAiNormalizer::new(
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

#[test]
fn unparseable_tool_arguments_then_clean_eof_is_internal_error() {
    // Case B: `call_BAD2`'s arguments never become valid JSON, and the stream simply ends
    // (clean EOF, no `finish_reason`, no `[DONE]`) — so the failure surfaces from `finalize`'s
    // call to `close_open_content`, tolerance rule 3's own code path. Before the fix, `finalize`
    // pushed `ToolBatchInvalidated`/`Finished` unconditionally after that call, so a turn that
    // failed to parse its arguments ALSO reported a successful `Finished { EndTurn }` — a turn
    // that both failed and succeeded, exactly what §3.1 exists to prevent.
    let bytes = format!(
        "{}{}",
        frame(r#"{"choices":[{"index":0,"delta":{"role":"assistant"},"finish_reason":null}]}"#),
        frame(
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_BAD2","function":{"name":"bash","arguments":"{\"cmd\":"}}]},"finish_reason":null}]}"#
        ),
    )
    .into_bytes();

    let events = normalize(&bytes);
    match events.last().unwrap() {
        Err(e) => {
            assert_eq!(e.class, ErrorClass::Internal);
            assert!(e.message.contains("bash"), "message: {}", e.message);
        }
        other => panic!("expected Err(Internal), got {other:?}"),
    }
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Ok(ProviderEvent::Finished { .. }))),
        "a turn that failed to parse its arguments must never also report Finished: {events:?}"
    );
}

// ---------------------------------------------------------------------------------------
// I2: a nullable `"error"` field present on every chunk must not be read as an error frame.
// ---------------------------------------------------------------------------------------

#[test]
fn null_error_field_does_not_kill_a_valid_stream() {
    // Several OpenAI-compatible gateways carry a nullable `error` field on every chunk (present,
    // but `null`, on success). The error-frame detector must only treat a non-null `"error"`
    // value as an error — `v.get("error").is_some()` alone is true even for `"error": null`.
    let bytes = format!(
        "{}{}{}",
        frame(
            r#"{"error":null,"choices":[{"index":0,"delta":{"role":"assistant","content":"hi"},"finish_reason":null}]}"#
        ),
        frame(r#"{"error":null,"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#),
        frame(
            r#"{"error":null,"choices":[],"usage":{"prompt_tokens":1,"completion_tokens":1}}"#
        ),
    )
    .into_bytes();

    let events = normalize(&bytes);
    assert!(
        events.iter().all(|e| e.is_ok()),
        "a null error field must not fail the stream: {events:?}"
    );
    match events.last().unwrap() {
        Ok(ProviderEvent::Finished { stop_reason, .. }) => {
            assert_eq!(*stop_reason, StopReason::EndTurn)
        }
        other => panic!("expected Finished(EndTurn), got {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------
// A fields-only SSE frame (keepalive) is ignored — mirrors the equivalent Anthropic test
// (Task 4 review carry, fixed in sse.rs).
// ---------------------------------------------------------------------------------------

#[test]
fn fields_only_sse_frame_is_ignored() {
    let bytes = fixture("openai/tool_calls.sse");
    let baseline = normalize(&bytes);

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
// I1: MessageStarted is guaranteed even when the wire never sends `delta.role` at all —
// routine on older llama.cpp/vLLM builds, this dialect's own target population (branch
// review). Gating on `role.is_some()` (the pre-fix behaviour) silently drops the event for
// exactly the servers this dialect exists to support.
// ---------------------------------------------------------------------------------------

#[test]
fn no_role_stream_with_content_synthesizes_message_started_from_chunk_model() {
    // No chunk ever carries `delta.role` -- only content. The sequence must still START with
    // MessageStarted, synthesized immediately before the first content event, using that same
    // chunk's `model`.
    let bytes = format!(
        "{}{}",
        frame(
            r#"{"model":"local-model-7b","choices":[{"index":0,"delta":{"content":"hi"},"finish_reason":null}]}"#
        ),
        frame(
            r#"{"model":"local-model-7b","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#
        ),
    )
    .into_bytes();

    let events = normalize(&bytes);
    assert_eq!(
        events.first(),
        Some(&Ok(ProviderEvent::MessageStarted {
            model: "local-model-7b".to_string()
        })),
        "sequence must START with the synthesized MessageStarted: {events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Ok(ProviderEvent::MessageStarted { .. })))
            .count(),
        1,
        "double-emission must be impossible: {events:?}"
    );
}

#[test]
fn no_role_no_model_stream_synthesizes_message_started_from_fallback_model() {
    // Neither `delta.role` nor `model` ever appears on the wire -- the exact case
    // `fallback_model` was documented to cover (openai.rs's `new()` doc), but which was
    // UNREACHABLE before this fix: a no-role stream never emitted MessageStarted at all, so
    // fallback_model was never read. Now it finally is.
    let bytes = format!(
        "{}{}",
        frame(r#"{"choices":[{"index":0,"delta":{"content":"hi"},"finish_reason":null}]}"#),
        frame(r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#),
    )
    .into_bytes();

    let events = normalize(&bytes);
    assert_eq!(
        events.first(),
        Some(&Ok(ProviderEvent::MessageStarted {
            model: "fallback-model".to_string()
        })),
        "fallback_model must finally be reachable here: {events:?}"
    );
}

#[test]
fn role_present_path_is_unchanged_message_started_from_role_chunk_model() {
    // The role-present path must be byte-identical to before: MessageStarted still fires on
    // the first chunk carrying `delta.role`, using THAT chunk's model, not the later
    // content-carrying chunk's.
    let bytes = format!(
        "{}{}{}",
        frame(r#"{"model":"role-chunk-model","choices":[{"index":0,"delta":{"role":"assistant"},"finish_reason":null}]}"#),
        frame(r#"{"model":"content-chunk-model","choices":[{"index":0,"delta":{"content":"hi"},"finish_reason":null}]}"#),
        frame(r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#),
    )
    .into_bytes();

    let events = normalize(&bytes);
    assert_eq!(
        events.first(),
        Some(&Ok(ProviderEvent::MessageStarted {
            model: "role-chunk-model".to_string()
        })),
        "role-present path must be unchanged: {events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Ok(ProviderEvent::MessageStarted { .. })))
            .count(),
        1,
        "double-emission must be impossible: {events:?}"
    );
}

// ---------------------------------------------------------------------------------------
// I4: the empty/keepalive-only-200 dialect divergence, pinned on the OpenAI side (spec §9.6
// item 7). Compounds with I1: this is also the boundary I1's synthesis must respect -- nothing
// arrived, so nothing is synthesized in front of it.
// ---------------------------------------------------------------------------------------

#[test]
fn empty_and_keepalive_only_200_yield_finished_with_no_message_started() {
    // A truly empty body: the SSE reader hits EOF before a single frame. Tolerance rule 3
    // (spec §5.3) reads this as a polite EndTurn, not a failure -- but nothing ever arrived, so
    // there is no first content event to synthesize MessageStarted in front of (I1's boundary).
    let empty_events = normalize(&[]);
    assert_eq!(
        empty_events,
        vec![Ok(ProviderEvent::Finished {
            stop_reason: StopReason::EndTurn,
            usage: None,
            cache: CacheObservation {
                hit: false,
                unreported: true,
            },
        })],
        "empty body: exactly bare Finished, no MessageStarted: {empty_events:?}"
    );

    // A keepalive-only body: one fields-only frame (no `data:` line at all), discarded by the
    // framer (Task 4/5 review carry), then EOF -- reads identically to truly empty.
    let keepalive_events = normalize(b"id: heartbeat-1\n\n");
    assert_eq!(
        keepalive_events, empty_events,
        "a keepalive-only body must read identically to a truly empty one: {keepalive_events:?}"
    );
}
