//! Task 3 acceptance tests: request shaping (both dialects) and the prefix witness.

mod support;

use hephaestus_events::{BlobHash, CacheBreakReason, ErrorClass};
use hephaestus_providers::{
    CacheObservation, ProviderConfig, RequestParams, ShapingDiagnostics, attribute_cache_break,
    digest_json, fnv1a_64, shape_anthropic, shape_openai,
};
use support::*;

fn params() -> RequestParams {
    RequestParams {
        model: "claude-x".to_string(),
        max_output_tokens: 4096,
        temperature: Some(0.7),
        top_p: None,
        stop_sequences: vec![],
        reasoning_effort: None,
    }
}

fn config() -> ProviderConfig {
    ProviderConfig {
        name: "test-provider".to_string(),
        base_url: "https://example.invalid".to_string(),
        api_key: "sk-test".to_string(),
        extra_headers: vec![],
    }
}

// ---------------------------------------------------------------------------------------
// Anthropic
// ---------------------------------------------------------------------------------------

#[test]
fn anthropic_preamble_shape() {
    let ctx = ctx_preamble_with_message("be helpful", &["read", "write"], "hi");
    let shaped = shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();

    let system = shaped.body["system"].as_array().unwrap();
    assert_eq!(system.len(), 1);
    assert_eq!(system[0]["type"], "text");
    assert_eq!(system[0]["text"], "be helpful");
    assert_eq!(system[0]["cache_control"]["type"], "ephemeral");

    let tools = shaped.body["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    assert!(tools[0].get("cache_control").is_none());
    assert_eq!(tools[1]["cache_control"]["type"], "ephemeral");
}

#[test]
fn anthropic_empty_catalog_omits_tools() {
    let ctx = ctx_preamble_with_message("be helpful", &[], "hi");
    let shaped = shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    assert!(shaped.body.get("tools").is_none());
}

// `anthropic_no_preamble_omits_system` (the old test 3) no longer has a reachable fixture:
// `EventLog::append` rejects any non-`Preamble` surface event before a `Preamble`
// (`PreambleMissing`), and `Preamble` always carries a `SystemPrompt` (never optional), so
// "no preamble, but at least one node" is structurally unreachable — `ctx.system_prompt() ==
// None` implies `ctx.nodes().is_empty()`, which is exactly `anthropic_empty_context_is_invalid_request`
// below. That test is what subsumes this one under the amended "no nodes" rule.

#[test]
fn anthropic_coalesces_tool_results_into_one_user_message() {
    let ctx = ctx_two_tool_turn();
    let shaped = shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();

    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[1]["role"], "assistant");
    assert_eq!(messages[2]["role"], "user");

    let results = messages[2]["content"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["type"], "tool_result");
    assert_eq!(results[0]["tool_use_id"], "toolu_01ABCdef");
    assert_eq!(results[1]["tool_use_id"], "call_xyz");
}

#[test]
fn anthropic_coalesces_results_then_prelude() {
    let ctx = ctx_results_then_next_step_prelude();
    let shaped = shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();

    let last = messages.last().unwrap();
    assert_eq!(last["role"], "user");
    let blocks = last["content"].as_array().unwrap();
    assert_eq!(blocks.len(), 3);
    assert_eq!(blocks[0]["type"], "tool_result");
    assert_eq!(blocks[1]["type"], "tool_result");
    assert_eq!(blocks[2]["type"], "text");
}

#[test]
fn anthropic_coalesces_consecutive_preludes() {
    let ctx = ctx_multi_prelude();
    let shaped = shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();

    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["role"], "user");
    let blocks = messages[0]["content"].as_array().unwrap();
    assert_eq!(blocks.len(), 3);
    assert!(blocks.iter().all(|b| b["type"] == "text"));
}

#[test]
fn anthropic_assistant_tool_use_blocks_in_slot_order() {
    let ctx = ctx_two_tool_turn();
    let shaped = shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();
    let assistant = &messages[1];
    assert_eq!(assistant["role"], "assistant");
    let blocks = assistant["content"].as_array().unwrap();

    assert_eq!(blocks[0]["type"], "text");
    assert_eq!(blocks[1]["type"], "tool_use");
    assert_eq!(blocks[1]["id"], "toolu_01ABCdef");
    assert_eq!(blocks[1]["name"], "read");
    assert_eq!(blocks[2]["type"], "tool_use");
    assert_eq!(blocks[2]["id"], "call_xyz");
    assert_eq!(blocks[2]["name"], "bash");
}

#[test]
fn anthropic_drops_unsigned_thinking_keeps_signed() {
    let ctx = ctx_with_thinking();
    let shaped = shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();
    let blocks = messages[0]["content"].as_array().unwrap();

    assert_eq!(blocks[0]["type"], "thinking");
    assert_eq!(blocks[0]["signature"], "sig-abc123");

    assert_eq!(shaped.diagnostics.thinking_dropped_unsigned, 1);
    assert_eq!(shaped.diagnostics.thinking_dropped_unsupported, 0);
}

// Task 16 test 1 (protocol-amendments-gui.md §2.6, Ruling B6): a resolvable image in a user
// message becomes a base64 `image` source block, with no dimensions — Anthropic derives them.
#[test]
fn an_anthropic_user_message_with_an_image_emits_a_base64_source_block() {
    let ctx = ctx_with_image();
    let blobs = FixtureBlobs::empty().with(BlobHash::new("deadbeef"), "ZmFrZS1pbWFnZS1ieXRlcw==");
    let shaped = shape_anthropic(&ctx, &params(), &config(), &blobs).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();
    let blocks = messages[0]["content"].as_array().unwrap();

    assert_eq!(
        blocks.len(),
        2,
        "text block plus the resolved image: {blocks:?}"
    );
    assert_eq!(blocks[0]["type"], "text");
    assert_eq!(blocks[0]["text"], "what is this a screenshot of?");
    assert_eq!(blocks[1]["type"], "image");
    assert_eq!(blocks[1]["source"]["type"], "base64");
    assert_eq!(blocks[1]["source"]["media_type"], "image/png");
    assert_eq!(blocks[1]["source"]["data"], "ZmFrZS1pbWFnZS1ieXRlcw==");
    assert!(
        blocks[1]["source"].get("width").is_none() && blocks[1].get("width").is_none(),
        "Anthropic derives dimensions from the bytes; shaping must not send them: {blocks:?}"
    );
    assert!(
        blocks[1]["source"].get("height").is_none() && blocks[1].get("height").is_none(),
        "Anthropic derives dimensions from the bytes; shaping must not send them: {blocks:?}"
    );

    assert_eq!(shaped.diagnostics.image_dropped_unsupported, 0);
    assert_eq!(shaped.diagnostics.image_dropped_unresolved, 0);
}

// Task 16 test 2: Anthropic accepts an image inside `tool_result.content` with no special case —
// the same `anthropic_content_blocks` function feeds both positions.
#[test]
fn an_anthropic_tool_result_may_carry_an_image() {
    let ctx = ctx_tool_result_with_image();
    let blobs = FixtureBlobs::empty().with(BlobHash::new("toolresult-image"), "dG9vbC1yZXN1bHQ=");
    let shaped = shape_anthropic(&ctx, &params(), &config(), &blobs).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();
    let tool_result_message = messages
        .iter()
        .find(|m| {
            m["content"]
                .as_array()
                .is_some_and(|blocks| blocks.iter().any(|b| b["type"] == "tool_result"))
        })
        .expect("a message carrying the tool_result block");
    let tool_result = tool_result_message["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["type"] == "tool_result")
        .unwrap();
    let inner = tool_result["content"].as_array().unwrap();

    assert_eq!(
        inner.len(),
        2,
        "text plus image inside the tool_result: {inner:?}"
    );
    assert_eq!(inner[0]["type"], "text");
    assert_eq!(inner[1]["type"], "image");
    assert_eq!(inner[1]["source"]["data"], "dG9vbC1yZXN1bHQ=");
    assert_eq!(shaped.diagnostics.image_dropped_unresolved, 0);
}

#[test]
fn anthropic_drops_empty_text_block() {
    let ctx = ctx_user_message_with_empty_text();
    let shaped = shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1);
    let blocks = messages[0]["content"].as_array().unwrap();
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0]["text"], "hello");
}

#[test]
fn anthropic_error_result_sets_is_error() {
    let ctx = ctx_with_error_result();
    let shaped = shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();
    let last = messages.last().unwrap();
    let block = &last["content"].as_array().unwrap()[0];
    assert_eq!(block["type"], "tool_result");
    assert_eq!(block["is_error"], true);
}

#[test]
fn anthropic_breakpoints_empty_catalog() {
    // The existing tool-less fixture, kept for PLACEMENT: two markers (system + rolling), and
    // the rolling one is not on a message of the highest step.
    let ctx = ctx_results_then_next_step_prelude();
    let shaped = shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let body = serde_json::to_string(&shaped.body).unwrap();
    let marker_count = body.matches("cache_control").count();
    assert_eq!(
        marker_count, 2,
        "expected exactly two cache_control markers in {body}"
    );

    // The highest step holds only the trailing coalesced message (results + next-step
    // prelude); it belongs wholly to the current step and must carry no marker at all.
    let messages = shaped.body["messages"].as_array().unwrap();
    let last = messages.last().unwrap();
    let blocks = last["content"].as_array().unwrap();
    assert!(
        blocks.iter().all(|b| b.get("cache_control").is_none()),
        "the coalesced message belongs to the current step: {last}"
    );
    // It lands on the prior (assistant) message instead.
    let assistant = &messages[1];
    assert_eq!(assistant["role"], "assistant");
    let assistant_blocks = assistant["content"].as_array().unwrap();
    assert!(
        assistant_blocks
            .last()
            .unwrap()
            .get("cache_control")
            .is_some(),
        "expected the rolling breakpoint on the prior assistant message: {assistant}"
    );
}

#[test]
fn anthropic_breakpoints_with_tools() {
    // The configuration every real request has: tool catalog, system prompt, and settled
    // history all present at once — all three cache_control markers.
    let ctx = ctx_tools_then_next_step_prelude();
    let shaped = shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let body = serde_json::to_string(&shaped.body).unwrap();
    let marker_count = body.matches("cache_control").count();
    assert_eq!(
        marker_count, 3,
        "expected exactly three cache_control markers in {body}"
    );

    let tools = shaped.body["tools"].as_array().unwrap();
    assert!(
        tools[0].get("cache_control").is_none(),
        "no marker on any tool entry but the last: {tools:?}"
    );
    assert_eq!(tools.last().unwrap()["cache_control"]["type"], "ephemeral");
    assert_eq!(
        shaped.body["system"][0]["cache_control"]["type"],
        "ephemeral"
    );
}

#[test]
fn anthropic_no_rolling_breakpoint_on_first_request() {
    // Every node in the opening turn is in the highest (only) step, so there is no settled
    // history yet and no rolling marker — with tools present, and without.
    let with_tools = ctx_two_tool_turn();
    let shaped =
        shape_anthropic(&with_tools, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let body = serde_json::to_string(&shaped.body).unwrap();
    assert_eq!(
        body.matches("cache_control").count(),
        2,
        "tools + system, no rolling marker: {body}"
    );
    assert!(shaped.witness.message_digests.is_empty());

    let without_tools = ctx_preamble_with_message("be helpful", &[], "hi");
    let shaped =
        shape_anthropic(&without_tools, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let body = serde_json::to_string(&shaped.body).unwrap();
    assert_eq!(
        body.matches("cache_control").count(),
        1,
        "system only, no rolling marker: {body}"
    );
    assert!(shaped.witness.message_digests.is_empty());
}

#[test]
fn anthropic_breakpoint_message_spans_steps() {
    // A step's `Results` coalesce with the next step's `Prelude`: the rolling marker lands on
    // the PRIOR assistant message, not on the coalesced one, because the coalesced message
    // belongs to the current (later) step.
    let ctx = ctx_results_then_next_step_prelude();
    let shaped = shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();

    let coalesced = messages.last().unwrap();
    let coalesced_blocks = coalesced["content"].as_array().unwrap();
    assert_eq!(coalesced_blocks.len(), 3);
    assert!(
        coalesced_blocks
            .iter()
            .all(|b| b.get("cache_control").is_none()),
        "no block of the current-step message may carry the marker: {coalesced}"
    );

    let prior_assistant = &messages[1];
    assert_eq!(prior_assistant["role"], "assistant");
    let prior_blocks = prior_assistant["content"].as_array().unwrap();
    assert!(prior_blocks.last().unwrap().get("cache_control").is_some());
}

#[test]
fn anthropic_empty_context_is_invalid_request() {
    let ctx = ctx_empty();
    let err = shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap_err();
    assert_eq!(err.class, ErrorClass::InvalidRequest);
}

#[test]
fn anthropic_empty_system_string_omits_system() {
    let ctx = ctx_empty_system_prompt_with_message("hi");
    let shaped = shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    assert!(shaped.body.get("system").is_none());
}

#[test]
fn preamble_only_context_does_not_panic() {
    // A preamble with no nodes at all: `InvalidRequest`, not a panic, in both dialects.
    let ctx = ctx_preamble_only("be helpful", &["read"]);

    let anthropic_err =
        shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap_err();
    assert_eq!(anthropic_err.class, ErrorClass::InvalidRequest);

    let openai_err = shape_openai(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap_err();
    assert_eq!(openai_err.class, ErrorClass::InvalidRequest);
}

#[test]
fn anthropic_sets_stream_true() {
    let ctx = ctx_two_tool_turn();
    let shaped = shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    assert_eq!(shaped.body["stream"], true);
}

#[test]
fn anthropic_thinking_hoisted_per_coalesced_message() {
    // Two adjacent `Assistant` nodes coalesce into one message with both thinking blocks
    // first, in encounter order — the wire validates hoisting at the message level, not the
    // node level.
    let ctx = ctx_two_adjacent_assistants_with_thinking();
    let shaped = shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();
    assert_eq!(
        messages.len(),
        1,
        "two adjacent Assistant nodes must coalesce"
    );

    let blocks = messages[0]["content"].as_array().unwrap();
    assert_eq!(blocks.len(), 4);
    assert_eq!(blocks[0]["type"], "thinking");
    assert_eq!(blocks[0]["signature"], "sig-a");
    assert_eq!(blocks[1]["type"], "thinking");
    assert_eq!(blocks[1]["signature"], "sig-b");
    assert_eq!(blocks[2]["type"], "text");
    assert_eq!(blocks[2]["text"], "answer a");
    assert_eq!(blocks[3]["type"], "text");
    assert_eq!(blocks[3]["text"], "answer b");
}

// ---------------------------------------------------------------------------------------
// OpenAI-compatible
// ---------------------------------------------------------------------------------------

#[test]
fn openai_system_is_first_message() {
    let ctx = ctx_two_tool_turn();
    let shaped = shape_openai(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[0]["content"], "you are a coding agent");
}

#[test]
fn openai_tool_arguments_are_a_json_string() {
    let ctx = ctx_two_tool_turn();
    let shaped = shape_openai(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();
    let assistant = messages.iter().find(|m| m["role"] == "assistant").unwrap();
    let tool_calls = assistant["tool_calls"].as_array().unwrap();
    let arguments = &tool_calls[0]["function"]["arguments"];
    assert!(
        arguments.is_string(),
        "arguments must be a JSON string, got {arguments}"
    );
    let parsed: serde_json::Value = serde_json::from_str(arguments.as_str().unwrap()).unwrap();
    assert_eq!(parsed, serde_json::json!({"path": "test.rs"}));
}

#[test]
fn openai_tool_results_are_separate_messages() {
    let ctx = ctx_two_tool_turn();
    let shaped = shape_openai(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();
    let roles: Vec<&str> = messages
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, vec!["system", "user", "assistant", "tool", "tool"]);
}

#[test]
fn openai_error_result_is_prefixed() {
    let ctx = ctx_with_error_result();
    let shaped = shape_openai(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();
    let tool_message = messages.iter().find(|m| m["role"] == "tool").unwrap();
    let content = tool_message["content"].as_str().unwrap();
    assert!(content.starts_with("Error: "), "got {content}");
}

#[test]
fn openai_drops_all_thinking() {
    let ctx = ctx_with_thinking();
    let shaped = shape_openai(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    assert_eq!(shaped.diagnostics.thinking_dropped_unsupported, 2);
    assert_eq!(shaped.diagnostics.thinking_dropped_unsigned, 0);
}

// Task 16 test 3 — THE MOST IMPORTANT TEST IN THIS BATCH (protocol-amendments-gui.md §2.6): a
// `user` message with no image must shape BYTE-IDENTICAL to before this task, because most
// local servers this dialect exists to reach (llama.cpp, vLLM, Ollama, LM Studio) accept only
// the plain-string `content` form.
//
// GOLDEN CAPTURE: this exact string was captured 2026-08-29, BEFORE any of Task 16's shape.rs
// changes landed, by temporarily reverting `AnthropicProvider`/`OpenAiProvider::shape` to call
// the pre-Task-16 3-argument `shape_openai(ctx, params, config)` and running
// `shape_openai(&ctx_two_tool_turn(), &params(), &config())` through
// `serde_json::to_string(&shaped.body)` with a throwaway `panic!`-and-`--nocapture` test. The
// two argument-count reverts were undone immediately afterward; no behavioral line of
// `shape_openai` was touched before this string was captured. If this test is ever "fixed" by
// re-capturing the golden AFTER a behavior change, it stops pinning anything — see CLAUDE.md's
// test-first rule.
#[test]
fn an_openai_user_message_without_an_image_is_byte_identical_to_today() {
    const GOLDEN: &str = r#"{"max_tokens":4096,"messages":[{"content":"you are a coding agent","role":"system"},{"content":"fix the failing test","role":"user"},{"content":"let me check","role":"assistant","tool_calls":[{"function":{"arguments":"{\"path\":\"test.rs\"}","name":"read"},"id":"toolu_01ABCdef","type":"function"},{"function":{"arguments":"{\"cmd\":\"cargo test\"}","name":"bash"},"id":"call_xyz","type":"function"}]},{"content":"fn test() { ... }","role":"tool","tool_call_id":"toolu_01ABCdef"},{"content":"test failed: assertion","role":"tool","tool_call_id":"call_xyz"}],"model":"claude-x","stream":true,"stream_options":{"include_usage":true},"temperature":0.699999988079071,"tools":[{"function":{"description":"the read tool","name":"read","parameters":{"properties":{},"type":"object"}},"type":"function"},{"function":{"description":"the bash tool","name":"bash","parameters":{"properties":{},"type":"object"}},"type":"function"}]}"#;

    let ctx = ctx_two_tool_turn();
    let shaped = shape_openai(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let actual = serde_json::to_string(&shaped.body).unwrap();
    assert_eq!(
        actual, GOLDEN,
        "OpenAI text-only shaping must not have moved a byte"
    );

    // No image anywhere in this fixture: every `content` field stays a plain string, never an
    // array, and both new counters stay at zero.
    for message in shaped.body["messages"].as_array().unwrap() {
        if let Some(content) = message.get("content") {
            assert!(
                content.is_string() || content.is_null(),
                "a text-only message's content must stay a string (or null for tool-call-only \
                 assistant messages), never an array: {content:?}"
            );
        }
    }
    assert_eq!(shaped.diagnostics.image_dropped_unsupported, 0);
    assert_eq!(shaped.diagnostics.image_dropped_unresolved, 0);
}

// Task 16 test 4: a resolvable image in a `user` message switches `content` to the array form.
#[test]
fn an_openai_user_message_with_an_image_becomes_an_array_of_parts() {
    let ctx = ctx_with_image();
    let blobs = FixtureBlobs::empty().with(BlobHash::new("deadbeef"), "ZmFrZS1pbWFnZS1ieXRlcw==");
    let shaped = shape_openai(&ctx, &params(), &config(), &blobs).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();
    let user = messages
        .iter()
        .find(|m| m["role"] == "user")
        .expect("a user message");
    let parts = user["content"]
        .as_array()
        .expect("an image-bearing user message must shape to an array");

    assert_eq!(parts.len(), 2, "text part plus image part: {parts:?}");
    assert_eq!(parts[0]["type"], "text");
    assert_eq!(parts[0]["text"], "what is this a screenshot of?");
    assert_eq!(parts[1]["type"], "image_url");
    assert_eq!(
        parts[1]["image_url"]["url"],
        "data:image/png;base64,ZmFrZS1pbWFnZS1ieXRlcw=="
    );
    assert_eq!(shaped.diagnostics.image_dropped_unsupported, 0);
    assert_eq!(shaped.diagnostics.image_dropped_unresolved, 0);
}

// Task 16 test 5: the coalescing merge at the OpenAI user-message join must handle string∥array
// in either order (protocol-amendments-gui.md §2.6 — "this is where the change actually
// bites"). Built directly against `merge_openai_content` via two `UserOrigin`s in one step so
// `shape_openai`'s own coalescing loop drives the merge, not a hand-rolled call.
#[test]
fn the_openai_coalescing_merge_handles_string_and_array_in_both_orders() {
    let blobs = || FixtureBlobs::empty().with(BlobHash::new("deadbeef"), "aW1hZ2U=");

    // Case 1: string ∥ string — byte-identical to the pre-Task-16 merge.
    {
        let ctx = ctx_multi_prelude();
        let shaped = shape_openai(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
        let messages = shaped.body["messages"].as_array().unwrap();
        let user_messages: Vec<_> = messages.iter().filter(|m| m["role"] == "user").collect();
        assert_eq!(
            user_messages.len(),
            1,
            "all three preludes coalesce into one user message: {messages:?}"
        );
        let content = &user_messages[0]["content"];
        assert!(
            content.is_string(),
            "string ∥ string must merge to a string: {content:?}"
        );
        assert_eq!(content, "start the task\nactually wait\ngo ahead now");
    }

    // Case 2: array ∥ string — an image-bearing prelude followed by a plain-text one.
    {
        let ctx = ctx_two_messages_image_then_text();
        let shaped = shape_openai(&ctx, &params(), &config(), &blobs()).unwrap();
        let messages = shaped.body["messages"].as_array().unwrap();
        let user = messages.iter().find(|m| m["role"] == "user").unwrap();
        let parts = user["content"]
            .as_array()
            .expect("array ∥ string merges to an array");
        assert_eq!(
            parts.len(),
            2,
            "one merged text part, one image part: {parts:?}"
        );
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[0]["text"], "look at this\nand read this too");
        assert_eq!(parts[1]["type"], "image_url");
    }

    // Case 3: string ∥ array — the same two messages in the opposite order.
    {
        let ctx = ctx_two_messages_text_then_image();
        let shaped = shape_openai(&ctx, &params(), &config(), &blobs()).unwrap();
        let messages = shaped.body["messages"].as_array().unwrap();
        let user = messages.iter().find(|m| m["role"] == "user").unwrap();
        let parts = user["content"]
            .as_array()
            .expect("string ∥ array merges to an array");
        assert_eq!(
            parts.len(),
            2,
            "one merged text part, one image part: {parts:?}"
        );
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[0]["text"], "read this too\nlook at this");
        assert_eq!(parts[1]["type"], "image_url");
    }

    // Case 4: array ∥ array — two image-bearing messages coalescing, images kept in surface
    // order (existing message's image first, then the new one's). Review-4 F3: the two
    // images are DISTINCT hashes/mimes (`ctx_two_messages_both_images` no longer shares one
    // hash between them), so asserting the exact data URLs in order actually pins the order
    // — swapping the `extend` calls in `merge_openai_content` would flip them and fail here.
    {
        let ctx = ctx_two_messages_both_images();
        let blobs_both = FixtureBlobs::empty()
            .with(BlobHash::new("deadbeef"), "aW1hZ2U=")
            .with(BlobHash::new("cafef00d"), "c2Vjb25kLWltYWdl");
        let shaped = shape_openai(&ctx, &params(), &config(), &blobs_both).unwrap();
        let messages = shaped.body["messages"].as_array().unwrap();
        let user = messages.iter().find(|m| m["role"] == "user").unwrap();
        let parts = user["content"]
            .as_array()
            .expect("array ∥ array merges to an array");
        assert_eq!(
            parts.len(),
            3,
            "one merged text part, then both images in surface order: {parts:?}"
        );
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[1]["type"], "image_url");
        assert_eq!(
            parts[1]["image_url"]["url"], "data:image/png;base64,aW1hZ2U=",
            "the FIRST message's image must come first: {parts:?}"
        );
        assert_eq!(parts[2]["type"], "image_url");
        assert_eq!(
            parts[2]["image_url"]["url"], "data:image/jpeg;base64,c2Vjb25kLWltYWdl",
            "the SECOND message's image must come second: {parts:?}"
        );
    }
}

// Task 16 test 6: a `{"role": "tool"}` message has no image representation at all — an `Image`
// inside a `ToolResult` is dropped and counted `image_dropped_unsupported`, unconditionally
// (unlike the `user` position, where the same absence is `image_dropped_unresolved`).
#[test]
fn an_image_in_an_openai_tool_message_is_dropped_and_counted_unsupported() {
    let ctx = ctx_tool_result_with_image();
    let blobs = FixtureBlobs::empty().with(BlobHash::new("toolresult-image"), "dG9vbC1yZXN1bHQ=");
    let shaped = shape_openai(&ctx, &params(), &config(), &blobs).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();
    let tool_message = messages
        .iter()
        .find(|m| m["role"] == "tool")
        .expect("a tool message");
    let content = tool_message["content"]
        .as_str()
        .expect("a tool message's content is always a plain string, even with a resolvable image");
    assert_eq!(content, "here is the screenshot");

    assert_eq!(shaped.diagnostics.image_dropped_unsupported, 1);
    assert_eq!(shaped.diagnostics.image_dropped_unresolved, 0);
}

// Review-4 F4 (BLOCKING): before this fix, `anthropic_content_blocks` treated an `assistant`-
// position `Image` exactly like a `user`/`tool_result`-position one — resolving it and
// embedding it as a real base64 `image` block inside `role: "assistant"` content, which
// Anthropic's Messages API rejects outright (wire-invalid), while `image_dropped_unsupported`
// stayed 0. providers-crate.md §4.4 rules that BOTH dialects drop and count an assistant image
// the same way; the OpenAI dialect already did (see the test above) — only Anthropic was
// wrong. This test proves the fix: the shaped body carries no `"type": "image"` block at all,
// and the counter reads exactly 1.
#[test]
fn an_anthropic_assistant_image_is_dropped_and_counted_unsupported() {
    let ctx = ctx_assistant_message_with_image();
    // Deliberately registered and resolvable — proves the block is dropped because of ITS
    // POSITION, not because the hash happens to be unresolvable (which would instead count
    // `image_dropped_unresolved`, the wrong counter).
    let blobs = FixtureBlobs::empty().with(BlobHash::new("assistant-image"), "c2NyZWVuc2hvdA==");
    let shaped = shape_anthropic(&ctx, &params(), &config(), &blobs).unwrap();

    let messages = shaped.body["messages"].as_array().unwrap();
    let assistant = messages
        .iter()
        .find(|m| m["role"] == "assistant")
        .expect("an assistant message");
    let blocks = assistant["content"].as_array().unwrap();
    assert!(
        blocks.iter().all(|b| b["type"] != "image"),
        "no assistant-position content block may be an image (wire-invalid at the Anthropic \
         API): {blocks:?}"
    );
    assert!(
        blocks
            .iter()
            .any(|b| b["type"] == "text" && b["text"] == "here's a screenshot"),
        "the text alongside the dropped image must still be present: {blocks:?}"
    );

    assert_eq!(shaped.diagnostics.image_dropped_unsupported, 1);
    assert_eq!(shaped.diagnostics.image_dropped_unresolved, 0);
}

// Task 16 test 7: an unresolvable hash is dropped and counted `image_dropped_unresolved` on
// BOTH dialects — `ctx_with_image()`'s hash is never registered in the empty `FixtureBlobs`
// used here.
#[test]
fn an_unresolvable_hash_is_dropped_and_counted_unresolved_on_both_dialects() {
    let ctx = ctx_with_image();

    let anthropic = shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let anthropic_blocks = anthropic.body["messages"][0]["content"].as_array().unwrap();
    assert_eq!(
        anthropic_blocks.len(),
        1,
        "only the text block survives: {anthropic_blocks:?}"
    );
    assert_eq!(anthropic.diagnostics.image_dropped_unresolved, 1);
    assert_eq!(anthropic.diagnostics.image_dropped_unsupported, 0);

    let openai = shape_openai(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let messages = openai.body["messages"].as_array().unwrap();
    let user = messages.iter().find(|m| m["role"] == "user").unwrap();
    // Review-4 F5: the image failed to resolve and no `image_url` part survives, so the
    // message builder now falls back to the plain STRING form (restoring the byte-identical
    // pre-image shape) instead of forcing an array holding only a lone text part — this
    // assertion used to read `user["content"].as_array()...`, which was the bug F5 fixes:
    // an unresolvable hash should not be able to switch a text-only message's wire shape.
    assert_eq!(
        user["content"],
        serde_json::json!("what is this a screenshot of?"),
        "an unresolved image with no surviving image_url must fall back to the string form: \
         {user:?}"
    );
    assert_eq!(openai.diagnostics.image_dropped_unresolved, 1);
    assert_eq!(openai.diagnostics.image_dropped_unsupported, 0);
}

// Review-4 F5 (BLOCKING): an unresolvable hash used to switch a `user` message to the array
// form even when nothing ends up in it worth an array — down to `"content": []` for an
// image-only message with no text at all. These two tests pin the fix's two named cases.

/// Image-only, unresolvable: `content` must come back as the plain string form — whatever
/// `openai_join_text` already produces for empty text (the pre-image code's own behavior for
/// a message with nothing else in it) — never `"content": []`.
#[test]
fn an_openai_image_only_unresolvable_message_falls_back_to_the_string_form() {
    let ctx = ctx_image_only();
    let shaped = shape_openai(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();
    let user = messages.iter().find(|m| m["role"] == "user").unwrap();
    assert_eq!(
        user["content"],
        serde_json::json!(""),
        "an image-only, unresolvable message must fall back to the string form, not \
         \"content\": []: {user:?}"
    );
    assert_eq!(shaped.diagnostics.image_dropped_unresolved, 1);
    assert_eq!(shaped.diagnostics.image_dropped_unsupported, 0);
}

/// Text + unresolvable image: the fallback string must be BYTE-EQUAL to the shape of the
/// exact same text with no image in `content` at all — proving the fallback is not merely "a
/// string", but the SAME string the no-image code path would have produced.
#[test]
fn an_openai_text_plus_unresolvable_image_message_is_byte_equal_to_the_no_image_shape() {
    let with_image = ctx_with_image();
    let without_image = ctx_preamble_with_message(
        "you are a coding agent",
        &[],
        "what is this a screenshot of?",
    );

    let shaped_with_image =
        shape_openai(&with_image, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let shaped_without_image =
        shape_openai(&without_image, &params(), &config(), &FixtureBlobs::empty()).unwrap();

    let user_with_image = shaped_with_image.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "user")
        .unwrap();
    let user_without_image = shaped_without_image.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "user")
        .unwrap();

    assert_eq!(
        user_with_image["content"], user_without_image["content"],
        "an unresolvable image alongside text must shape byte-identically to the same text \
         with no image at all: {user_with_image:?} vs {user_without_image:?}"
    );
    assert!(user_with_image["content"].is_string());
    assert_eq!(shaped_with_image.diagnostics.image_dropped_unresolved, 1);
    assert_eq!(shaped_with_image.diagnostics.image_dropped_unsupported, 0);
}

// Task 16 test 8: shaping is still pure relative to its inputs — the same context, params, and
// fixture `BlobSource` shape to byte-identical requests, twice, even through the new resolver
// path.
#[test]
fn shape_is_still_pure_given_its_inputs() {
    let ctx = ctx_with_image();
    let blobs = FixtureBlobs::empty().with(BlobHash::new("deadbeef"), "ZmFrZS1pbWFnZS1ieXRlcw==");

    let anthropic_first = shape_anthropic(&ctx, &params(), &config(), &blobs).unwrap();
    let anthropic_second = shape_anthropic(&ctx, &params(), &config(), &blobs).unwrap();
    assert_eq!(anthropic_first.body, anthropic_second.body);
    assert_eq!(anthropic_first.diagnostics, anthropic_second.diagnostics);

    let openai_first = shape_openai(&ctx, &params(), &config(), &blobs).unwrap();
    let openai_second = shape_openai(&ctx, &params(), &config(), &blobs).unwrap();
    assert_eq!(openai_first.body, openai_second.body);
    assert_eq!(openai_first.diagnostics, openai_second.diagnostics);
}

#[test]
fn openai_sets_stream_options_include_usage() {
    let ctx = ctx_two_tool_turn();
    let shaped = shape_openai(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    assert_eq!(shaped.body["stream"], true);
    assert_eq!(shaped.body["stream_options"]["include_usage"], true);
}

#[test]
fn openai_field_names_are_max_tokens_and_stop() {
    let ctx = ctx_two_tool_turn();
    let mut params_with_stop = params();
    params_with_stop.stop_sequences = vec!["STOP".to_string()];
    let shaped = shape_openai(&ctx, &params_with_stop, &config(), &FixtureBlobs::empty()).unwrap();

    assert!(shaped.body.get("max_tokens").is_some());
    assert!(shaped.body.get("stop").is_some());
    assert!(
        shaped.body.get("max_completion_tokens").is_none(),
        "OpenAI's newer field name must not appear"
    );
    assert!(
        shaped.body.get("stop_sequences").is_none(),
        "Anthropic's field name must not leak into the OpenAI dialect"
    );
}

#[test]
fn openai_tool_only_assistant_content_is_null() {
    let ctx = ctx_tool_call_only_assistant();
    let shaped = shape_openai(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();
    let assistant = messages.iter().find(|m| m["role"] == "assistant").unwrap();
    assert!(
        assistant["content"].is_null(),
        "expected null, got {}",
        assistant["content"]
    );
    assert!(assistant.get("tool_calls").is_some());
}

// ---------------------------------------------------------------------------------------
// Cross-dialect
// ---------------------------------------------------------------------------------------

#[test]
fn tool_use_id_round_trips_at_specific_json_paths() {
    let ctx = ctx_two_tool_turn();

    let anthropic = shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let messages = anthropic.body["messages"].as_array().unwrap();
    let assistant_blocks = messages[1]["content"].as_array().unwrap();
    let result_blocks = messages[2]["content"].as_array().unwrap();
    assert_eq!(assistant_blocks[1]["id"], "toolu_01ABCdef");
    assert_eq!(result_blocks[0]["tool_use_id"], "toolu_01ABCdef");
    assert_eq!(assistant_blocks[2]["id"], "call_xyz");
    assert_eq!(result_blocks[1]["tool_use_id"], "call_xyz");

    let openai = shape_openai(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let messages = openai.body["messages"].as_array().unwrap();
    let assistant = messages.iter().find(|m| m["role"] == "assistant").unwrap();
    let tool_calls = assistant["tool_calls"].as_array().unwrap();
    assert_eq!(tool_calls[0]["id"], "toolu_01ABCdef");
    assert_eq!(tool_calls[1]["id"], "call_xyz");
    let tool_messages: Vec<&serde_json::Value> =
        messages.iter().filter(|m| m["role"] == "tool").collect();
    assert_eq!(tool_messages[0]["tool_call_id"], "toolu_01ABCdef");
    assert_eq!(tool_messages[1]["tool_call_id"], "call_xyz");
}

// ---------------------------------------------------------------------------------------
// The prefix witness
// ---------------------------------------------------------------------------------------

#[test]
fn witness_is_stable_across_identical_contexts() {
    let ctx_a = ctx_preamble_with_message("be helpful", &["read", "write"], "hi");
    let ctx_b = ctx_preamble_with_message("be helpful", &["read", "write"], "hi");

    let shaped_a = shape_anthropic(&ctx_a, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let shaped_b = shape_anthropic(&ctx_b, &params(), &config(), &FixtureBlobs::empty()).unwrap();

    assert_eq!(shaped_a.witness, shaped_b.witness);
    assert_eq!(
        shaped_a.witness.prefix_digest(),
        shaped_b.witness.prefix_digest()
    );
}

#[test]
fn witness_changes_component_wise() {
    let base = ctx_preamble_with_message("be helpful", &["read"], "hi");
    let base_witness = shape_anthropic(&base, &params(), &config(), &FixtureBlobs::empty())
        .unwrap()
        .witness;

    // Only the system prompt differs.
    let different_prompt = ctx_preamble_with_message("be very helpful", &["read"], "hi");
    let prompt_witness = shape_anthropic(
        &different_prompt,
        &params(),
        &config(),
        &FixtureBlobs::empty(),
    )
    .unwrap()
    .witness;
    assert_ne!(prompt_witness.system_digest, base_witness.system_digest);
    assert_eq!(prompt_witness.tools_digest, base_witness.tools_digest);
    assert_eq!(prompt_witness.params_digest, base_witness.params_digest);
    assert_eq!(prompt_witness.provider, base_witness.provider);

    // Only a tool's description differs; the name stays the same.
    let different_tool_description = ctx_preamble_with_tools(
        "be helpful",
        vec![hephaestus_events::ToolSchemaSnapshot {
            name: "read".to_string(),
            description: "a very different description".to_string(),
            input_schema: serde_json::json!({"type": "object", "properties": {}}),
        }],
    );
    let tool_witness = shape_anthropic(
        &different_tool_description,
        &params(),
        &config(),
        &FixtureBlobs::empty(),
    )
    .unwrap()
    .witness;
    assert_ne!(tool_witness.tools_digest, base_witness.tools_digest);
    assert_eq!(tool_witness.system_digest, base_witness.system_digest);
    assert_eq!(tool_witness.params_digest, base_witness.params_digest);

    // Only the temperature differs.
    let mut hotter_params = params();
    hotter_params.temperature = Some(1.0);
    let params_witness = shape_anthropic(&base, &hotter_params, &config(), &FixtureBlobs::empty())
        .unwrap()
        .witness;
    assert_ne!(params_witness.params_digest, base_witness.params_digest);
    assert_eq!(params_witness.system_digest, base_witness.system_digest);
    assert_eq!(params_witness.tools_digest, base_witness.tools_digest);

    // Only `ProviderConfig::name` differs.
    let mut other_provider = config();
    other_provider.name = "a-different-provider".to_string();
    let provider_witness =
        shape_anthropic(&base, &params(), &other_provider, &FixtureBlobs::empty())
            .unwrap()
            .witness;
    assert_ne!(provider_witness.provider, base_witness.provider);
    assert_eq!(provider_witness.system_digest, base_witness.system_digest);
    assert_eq!(provider_witness.tools_digest, base_witness.tools_digest);
    assert_eq!(provider_witness.params_digest, base_witness.params_digest);
    assert_eq!(
        provider_witness.message_digests,
        base_witness.message_digests
    );
}

#[test]
fn witness_message_digests_extend_under_growth() {
    // Shape a context, append a turn, reshape: the earlier `message_digests` must be a
    // `starts_with` prefix of the later one. The false-positive regression test.
    let before = shape_anthropic(
        &ctx_n_turns(2),
        &params(),
        &config(),
        &FixtureBlobs::empty(),
    )
    .unwrap()
    .witness;
    let after = shape_anthropic(
        &ctx_n_turns(3),
        &params(),
        &config(),
        &FixtureBlobs::empty(),
    )
    .unwrap()
    .witness;

    assert!(!before.message_digests.is_empty());
    assert!(
        after.message_digests.starts_with(&before.message_digests),
        "growth must extend the digest vector, not change its prefix: \
         before={:?} after={:?}",
        before.message_digests,
        after.message_digests
    );
    assert_eq!(
        attribute_cache_break(
            Some(&before),
            &after,
            CacheObservation {
                hit: false,
                unreported: false
            },
            false
        ),
        Some(CacheBreakReason::TtlExpired),
        "ordinary growth must never be reported as HistoryRewritten"
    );
}

#[test]
fn witness_message_digests_diverge_under_compaction() {
    // A `Shadow` rewriting an early step's visible content breaks the prefix relation at that
    // index. The true positive.
    let before = shape_anthropic(
        &ctx_n_turns(3),
        &params(),
        &config(),
        &FixtureBlobs::empty(),
    )
    .unwrap()
    .witness;
    let after = shape_anthropic(
        &ctx_n_turns_with_step_0_rewritten(3),
        &params(),
        &config(),
        &FixtureBlobs::empty(),
    )
    .unwrap()
    .witness;

    assert_ne!(before.message_digests[0], after.message_digests[0]);
    assert!(!after.message_digests.starts_with(&before.message_digests));
    assert_eq!(
        attribute_cache_break(
            Some(&before),
            &after,
            CacheObservation {
                hit: false,
                unreported: false
            },
            false
        ),
        Some(CacheBreakReason::HistoryRewritten)
    );
}

#[test]
fn dropped_content_does_not_move_a_digest() {
    // A `Shadow` whose only effect is a content-shaping drop (an unsigned thinking block)
    // leaves every digest byte-identical: the shaped bytes never changed. The finding that
    // forced the redesign.
    let plain = shape_anthropic(
        &ctx_n_turns(3),
        &params(),
        &config(),
        &FixtureBlobs::empty(),
    )
    .unwrap()
    .witness;
    let shadowed = shape_anthropic(
        &ctx_n_turns_with_dropped_content_shadow(3),
        &params(),
        &config(),
        &FixtureBlobs::empty(),
    )
    .unwrap()
    .witness;

    assert_eq!(plain.message_digests, shadowed.message_digests);
    assert_eq!(plain, shadowed);
}

#[test]
fn witness_excludes_post_breakpoint_messages() {
    // A change confined to the current (highest) step moves no digest in the vector, because
    // the current step is never part of the cacheable region.
    let base = shape_anthropic(
        &ctx_n_turns(2),
        &params(),
        &config(),
        &FixtureBlobs::empty(),
    )
    .unwrap()
    .witness;
    let changed = shape_anthropic(
        &ctx_n_turns_with_current_step_changed(2),
        &params(),
        &config(),
        &FixtureBlobs::empty(),
    )
    .unwrap()
    .witness;

    assert_eq!(base.message_digests, changed.message_digests);
}

#[test]
fn fnv1a_golden_vectors() {
    assert_eq!(fnv1a_64(b""), 0xcbf2_9ce4_8422_2325);
    assert_eq!(fnv1a_64(b"a"), 0xaf63_dc4c_8601_ec8c);
    assert_eq!(fnv1a_64(b"foobar"), 0x8594_4171_f739_67e8);
    // Sanity: digest_json is reachable from the crate root and agrees with fnv1a_64 directly.
    let value = serde_json::json!(null);
    assert_eq!(digest_json(&value), fnv1a_64(b"null"));
}

/// `serde_json::Map` is a `BTreeMap`: keys serialize sorted, not in insertion order. Fails
/// loudly if any workspace crate ever enables `serde_json/preserve_order`.
#[test]
fn digest_json_key_order_is_sorted() {
    let mut map = serde_json::Map::new();
    map.insert("z".to_string(), serde_json::json!(1));
    map.insert("a".to_string(), serde_json::json!(2));
    let value = serde_json::Value::Object(map);
    let bytes = serde_json::to_vec(&value).unwrap();
    assert_eq!(bytes, br#"{"a":2,"z":1}"#);
}

#[test]
fn attribute_cache_break_table() {
    use hephaestus_providers::PrefixWitness;

    fn witness(
        provider: &str,
        model: &str,
        system: u64,
        tools: u64,
        params: u64,
        messages: &[u64],
    ) -> PrefixWitness {
        PrefixWitness {
            provider: provider.to_string(),
            model: model.to_string(),
            system_digest: system,
            tools_digest: tools,
            params_digest: params,
            message_digests: messages.to_vec(),
        }
    }

    let base = witness("p", "m", 1, 1, 1, &[1]);

    // Row 1: a hit wins even when every digest differs.
    let all_different = witness("q", "other", 9, 9, 9, &[9]);
    assert_eq!(
        attribute_cache_break(
            Some(&base),
            &all_different,
            CacheObservation {
                hit: true,
                unreported: false
            },
            true
        ),
        None
    );

    // Row 2: unreported.
    assert_eq!(
        attribute_cache_break(
            Some(&base),
            &base,
            CacheObservation {
                hit: false,
                unreported: true
            },
            false
        ),
        None
    );

    // Row 3: first request.
    assert_eq!(
        attribute_cache_break(
            None,
            &base,
            CacheObservation {
                hit: false,
                unreported: false
            },
            false
        ),
        Some(CacheBreakReason::FirstRequest)
    );

    // Row 4: model changed.
    let model_changed = witness("p", "different", 1, 1, 1, &[1]);
    assert_eq!(
        attribute_cache_break(
            Some(&base),
            &model_changed,
            CacheObservation {
                hit: false,
                unreported: false
            },
            false
        ),
        Some(CacheBreakReason::ModelChanged)
    );

    // Row 4, the false-negative regression: a `provider` change ALONE (identical model)
    // reaches `ModelChanged` rather than falling through to `TtlExpired`.
    let provider_changed = witness("different-provider", "m", 1, 1, 1, &[1]);
    assert_eq!(
        attribute_cache_break(
            Some(&base),
            &provider_changed,
            CacheObservation {
                hit: false,
                unreported: false
            },
            false
        ),
        Some(CacheBreakReason::ModelChanged)
    );

    // Row 5: system prompt changed.
    let system_changed = witness("p", "m", 2, 1, 1, &[1]);
    assert_eq!(
        attribute_cache_break(
            Some(&base),
            &system_changed,
            CacheObservation {
                hit: false,
                unreported: false
            },
            false
        ),
        Some(CacheBreakReason::SystemPromptChanged)
    );

    // Row 6: tool catalog changed.
    let tools_changed = witness("p", "m", 1, 2, 1, &[1]);
    assert_eq!(
        attribute_cache_break(
            Some(&base),
            &tools_changed,
            CacheObservation {
                hit: false,
                unreported: false
            },
            false
        ),
        Some(CacheBreakReason::ToolCatalogChanged)
    );

    // Row 7: history rewritten — the cached prefix is no longer a prefix.
    let history_rewritten = witness("p", "m", 1, 1, 1, &[99]);
    assert_eq!(
        attribute_cache_break(
            Some(&base),
            &history_rewritten,
            CacheObservation {
                hit: false,
                unreported: false
            },
            false
        ),
        Some(CacheBreakReason::HistoryRewritten)
    );

    // Row 8: params changed.
    let params_changed = witness("p", "m", 1, 1, 2, &[1]);
    assert_eq!(
        attribute_cache_break(
            Some(&base),
            &params_changed,
            CacheObservation {
                hit: false,
                unreported: false
            },
            false
        ),
        Some(CacheBreakReason::ParamsChanged)
    );

    // Row 9: transport retry (everything else identical).
    assert_eq!(
        attribute_cache_break(
            Some(&base),
            &base,
            CacheObservation {
                hit: false,
                unreported: false
            },
            true
        ),
        Some(CacheBreakReason::TransportRetry)
    );

    // Row 10: TTL expired (everything identical, no retry).
    assert_eq!(
        attribute_cache_break(
            Some(&base),
            &base,
            CacheObservation {
                hit: false,
                unreported: false
            },
            false
        ),
        Some(CacheBreakReason::TtlExpired)
    );
}

// ---------------------------------------------------------------------------------------
// The diagnostics contract
// ---------------------------------------------------------------------------------------

#[test]
fn clean_shaping_reports_no_divergence() {
    let ctx = ctx_two_tool_turn();

    let anthropic = shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    assert!(anthropic.diagnostics.is_clean());
    assert_eq!(anthropic.diagnostics.detail(), None);

    let openai = shape_openai(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    assert!(openai.diagnostics.is_clean());
    assert_eq!(openai.diagnostics.detail(), None);
}

#[test]
fn divergence_detail_names_counts_and_reason() {
    let ctx = ctx_with_thinking();

    let anthropic = shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let detail = anthropic
        .diagnostics
        .detail()
        .expect("anthropic dropped an unsigned block");
    assert!(detail.contains('1'), "expected the count in {detail}");
    assert!(
        detail.to_lowercase().contains("signature"),
        "expected the reason in {detail}"
    );

    let openai = shape_openai(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let detail = openai
        .diagnostics
        .detail()
        .expect("openai dropped both thinking blocks");
    assert!(detail.contains('2'), "expected the count in {detail}");
    assert!(
        detail.to_lowercase().contains("dialect"),
        "expected the reason in {detail}"
    );
}

#[test]
fn shaping_diagnostics_are_not_clean_when_an_image_is_dropped() {
    let ctx = ctx_with_image();

    let anthropic = shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    assert!(!anthropic.diagnostics.is_clean());
    let detail = anthropic
        .diagnostics
        .detail()
        .expect("anthropic dropped an image");
    assert!(detail.contains('1'), "expected the count in {detail}");
    assert!(
        detail.to_lowercase().contains("image"),
        "expected the reason in {detail}"
    );

    let openai = shape_openai(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    assert!(!openai.diagnostics.is_clean());
    let detail = openai
        .diagnostics
        .detail()
        .expect("openai dropped an image");
    assert!(detail.contains('1'), "expected the count in {detail}");
    assert!(
        detail.to_lowercase().contains("image"),
        "expected the reason in {detail}"
    );
}

#[test]
fn shaping_diagnostics_are_not_clean_when_an_image_is_unresolved() {
    // `image_dropped_unresolved` now has a real producer through both dialects
    // (`an_unresolvable_hash_is_dropped_and_counted_unresolved_on_both_dialects`); this test
    // stays as a direct, implementation-independent check on `is_clean()`/`detail()`'s own
    // handling of the field, the shape `docs/design/protocol-amendments-gui.md` §2.6 documents.
    let diagnostics = ShapingDiagnostics {
        image_dropped_unresolved: 1,
        ..Default::default()
    };
    assert!(
        !diagnostics.is_clean(),
        "an unresolved image must not read as clean"
    );
    let detail = diagnostics
        .detail()
        .expect("an unresolved image must produce a detail string");
    assert!(detail.contains('1'), "expected the count in {detail}");
    assert!(
        detail.to_lowercase().contains("blob"),
        "expected the unresolved-specific reason (not the unsupported one) in {detail}"
    );
}

// ---------------------------------------------------------------------------------------
// Reasoning effort (the T4a brief): a request field, never prompt text, OpenAI dialect only
// ---------------------------------------------------------------------------------------

/// `Some(level)` is the top-level JSON field `"reasoning_effort": "<level>"` — what Ollama
/// measured on 2026-10-06 (`/v1/chat/completions`, `"none"` turned thinking off) — and nothing
/// else in the body moves.
#[test]
fn openai_some_reasoning_effort_is_a_top_level_field() {
    let ctx = ctx_two_tool_turn();
    let plain = shape_openai(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let mut with_effort = params();
    with_effort.reasoning_effort = Some("low".to_string());
    let shaped = shape_openai(&ctx, &with_effort, &config(), &FixtureBlobs::empty()).unwrap();

    assert_eq!(shaped.body["reasoning_effort"], "low");
    let mut without_the_field = shaped.body.clone();
    without_the_field
        .as_object_mut()
        .unwrap()
        .remove("reasoning_effort");
    assert_eq!(
        without_the_field, plain.body,
        "the field must be the only difference"
    );
}

/// `None` sends no field at all: no key, not even a `null`. The byte-for-byte half of this pin
/// is `an_openai_user_message_without_an_image_is_byte_identical_to_today`, whose golden was
/// captured before `reasoning_effort` existed and still passes with `params()` carrying `None`.
#[test]
fn openai_none_reasoning_effort_sends_no_field() {
    let ctx = ctx_two_tool_turn();
    let shaped = shape_openai(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    assert!(
        shaped.body.get("reasoning_effort").is_none(),
        "None must not even send a null: {}",
        serde_json::to_string(&shaped.body).unwrap()
    );
    assert!(
        !serde_json::to_string(&shaped.body)
            .unwrap()
            .contains("reasoning"),
        "no spelling of the field may appear when no level is chosen"
    );
}

/// The Anthropic dialect drops the field (this harness does not request extended thinking from
/// Anthropic yet): the request bytes are the same with and without it.
#[test]
fn anthropic_ignores_reasoning_effort() {
    let ctx = ctx_two_tool_turn();
    let plain = shape_anthropic(&ctx, &params(), &config(), &FixtureBlobs::empty()).unwrap();
    let mut with_effort = params();
    with_effort.reasoning_effort = Some("high".to_string());
    let shaped = shape_anthropic(&ctx, &with_effort, &config(), &FixtureBlobs::empty()).unwrap();

    assert_eq!(
        serde_json::to_vec(&shaped.body).unwrap(),
        serde_json::to_vec(&plain.body).unwrap(),
        "the Anthropic request bytes must not change"
    );
}

/// The params digest covers the field, so `RequestStarted.params_digest` is where a log shows
/// which level a request used: `Some("low")` and `None` digest differently, two levels digest
/// differently, and `None` digests EXACTLY as it did before the field existed.
#[test]
fn params_digest_covers_reasoning_effort_and_none_digests_as_before() {
    // FNV-1a 64 over `{"max_output_tokens":4096,"stop_sequences":[],"temperature":null,
    // "top_p":null}` — the sorted-key JSON `params_digest_value` built before this field, for
    // these params. Computed on 2026-10-08 at HEAD 334be53, BEFORE `RequestParams` gained
    // `reasoning_effort`, by an independent FNV-1a in Python — not by running this code.
    const DIGEST_BEFORE_THE_FIELD: &str = "c1c8bbfcc2434f18";

    let ctx = ctx_two_tool_turn();
    let digest_of = |effort: Option<&str>| {
        let mut p = params();
        p.temperature = None;
        p.reasoning_effort = effort.map(str::to_string);
        shape_openai(&ctx, &p, &config(), &FixtureBlobs::empty())
            .unwrap()
            .witness
            .params_digest()
    };

    assert_eq!(digest_of(None), DIGEST_BEFORE_THE_FIELD);
    assert_ne!(digest_of(Some("low")), digest_of(None));
    assert_ne!(digest_of(Some("low")), digest_of(Some("medium")));
    assert_eq!(digest_of(Some("low")), digest_of(Some("low")));
}
