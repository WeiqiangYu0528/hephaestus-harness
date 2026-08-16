//! Task 3 acceptance tests: request shaping (both dialects) and the prefix witness.

mod support;

use hephaestus_events::CacheBreakReason;
use hephaestus_providers::{
    CacheObservation, ProviderConfig, RequestParams, attribute_cache_break, digest_json, fnv1a_64,
    shape_anthropic, shape_openai,
};
use support::*;

fn params() -> RequestParams {
    RequestParams {
        model: "claude-x".to_string(),
        max_output_tokens: 4096,
        temperature: Some(0.7),
        top_p: None,
        stop_sequences: vec![],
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
    let ctx = ctx_preamble_only("be helpful", &["read", "write"]);
    let shaped = shape_anthropic(&ctx, &params(), &config()).unwrap();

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
    let ctx = ctx_preamble_only("be helpful", &[]);
    let shaped = shape_anthropic(&ctx, &params(), &config()).unwrap();
    assert!(shaped.body.get("tools").is_none());
}

#[test]
fn anthropic_no_preamble_omits_system() {
    let ctx = ctx_empty();
    let shaped = shape_anthropic(&ctx, &params(), &config()).unwrap();
    assert!(shaped.body.get("system").is_none());
}

#[test]
fn anthropic_coalesces_tool_results_into_one_user_message() {
    let ctx = ctx_two_tool_turn();
    let shaped = shape_anthropic(&ctx, &params(), &config()).unwrap();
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
    let shaped = shape_anthropic(&ctx, &params(), &config()).unwrap();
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
    let shaped = shape_anthropic(&ctx, &params(), &config()).unwrap();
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
    let shaped = shape_anthropic(&ctx, &params(), &config()).unwrap();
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
    let shaped = shape_anthropic(&ctx, &params(), &config()).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();
    let blocks = messages[0]["content"].as_array().unwrap();

    assert_eq!(blocks[0]["type"], "thinking");
    assert_eq!(blocks[0]["signature"], "sig-abc123");

    assert_eq!(shaped.diagnostics.thinking_dropped_unsigned, 1);
    assert_eq!(shaped.diagnostics.thinking_dropped_unsupported, 0);
}

#[test]
fn anthropic_drops_empty_text_block() {
    let ctx = ctx_user_message_with_empty_text();
    let shaped = shape_anthropic(&ctx, &params(), &config()).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1);
    let blocks = messages[0]["content"].as_array().unwrap();
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0]["text"], "hello");
}

#[test]
fn anthropic_error_result_sets_is_error() {
    let ctx = ctx_with_error_result();
    let shaped = shape_anthropic(&ctx, &params(), &config()).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();
    let last = messages.last().unwrap();
    let block = &last["content"].as_array().unwrap()[0];
    assert_eq!(block["type"], "tool_result");
    assert_eq!(block["is_error"], true);
}

#[test]
fn anthropic_rolling_breakpoint_is_before_current_step() {
    let ctx = ctx_results_then_next_step_prelude();
    let shaped = shape_anthropic(&ctx, &params(), &config()).unwrap();
    let body = serde_json::to_string(&shaped.body).unwrap();
    let marker_count = body.matches("cache_control").count();
    assert_eq!(
        marker_count, 2,
        "expected exactly two cache_control markers in {body}"
    );

    // The highest step (0,1) holds only the trailing prelude message's text block; the
    // second breakpoint must not land there.
    let messages = shaped.body["messages"].as_array().unwrap();
    let last = messages.last().unwrap();
    let blocks = last["content"].as_array().unwrap();
    let final_text_block = blocks.last().unwrap();
    assert!(
        final_text_block.get("cache_control").is_none(),
        "breakpoint must not land on the highest step's own content: {final_text_block}"
    );
    // It must land on one of the two tool_result blocks (from the prior step).
    let has_breakpoint_on_result = blocks[..blocks.len() - 1]
        .iter()
        .any(|b| b.get("cache_control").is_some());
    assert!(
        has_breakpoint_on_result,
        "expected the second breakpoint on a prior-step block"
    );
}

// ---------------------------------------------------------------------------------------
// OpenAI-compatible
// ---------------------------------------------------------------------------------------

#[test]
fn openai_system_is_first_message() {
    let ctx = ctx_two_tool_turn();
    let shaped = shape_openai(&ctx, &params(), &config()).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[0]["content"], "you are a coding agent");
}

#[test]
fn openai_tool_arguments_are_a_json_string() {
    let ctx = ctx_two_tool_turn();
    let shaped = shape_openai(&ctx, &params(), &config()).unwrap();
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
    let shaped = shape_openai(&ctx, &params(), &config()).unwrap();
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
    let shaped = shape_openai(&ctx, &params(), &config()).unwrap();
    let messages = shaped.body["messages"].as_array().unwrap();
    let tool_message = messages.iter().find(|m| m["role"] == "tool").unwrap();
    let content = tool_message["content"].as_str().unwrap();
    assert!(content.starts_with("Error: "), "got {content}");
}

#[test]
fn openai_drops_all_thinking() {
    let ctx = ctx_with_thinking();
    let shaped = shape_openai(&ctx, &params(), &config()).unwrap();
    assert_eq!(shaped.diagnostics.thinking_dropped_unsupported, 2);
    assert_eq!(shaped.diagnostics.thinking_dropped_unsigned, 0);
}

#[test]
fn openai_sets_stream_options_include_usage() {
    let ctx = ctx_preamble_only("be helpful", &[]);
    let shaped = shape_openai(&ctx, &params(), &config()).unwrap();
    assert_eq!(shaped.body["stream"], true);
    assert_eq!(shaped.body["stream_options"]["include_usage"], true);
}

// ---------------------------------------------------------------------------------------
// Cross-dialect
// ---------------------------------------------------------------------------------------

#[test]
fn tool_use_id_round_trips_verbatim() {
    let ctx = ctx_two_tool_turn();

    for shaped in [
        shape_anthropic(&ctx, &params(), &config()).unwrap(),
        shape_openai(&ctx, &params(), &config()).unwrap(),
    ] {
        let body = serde_json::to_string(&shaped.body).unwrap();
        assert!(
            body.contains("toolu_01ABCdef"),
            "missing anthropic-shaped id in {body}"
        );
        assert!(
            body.contains("call_xyz"),
            "missing openai-shaped id in {body}"
        );
    }
}

// ---------------------------------------------------------------------------------------
// The prefix witness
// ---------------------------------------------------------------------------------------

#[test]
fn witness_is_stable_across_identical_contexts() {
    let ctx_a = ctx_preamble_only("be helpful", &["read", "write"]);
    let ctx_b = ctx_preamble_only("be helpful", &["read", "write"]);

    let shaped_a = shape_anthropic(&ctx_a, &params(), &config()).unwrap();
    let shaped_b = shape_anthropic(&ctx_b, &params(), &config()).unwrap();

    assert_eq!(shaped_a.witness, shaped_b.witness);
    assert_eq!(
        shaped_a.witness.prefix_digest(),
        shaped_b.witness.prefix_digest()
    );
}

#[test]
fn witness_changes_component_wise() {
    let base = ctx_preamble_only("be helpful", &["read"]);
    let base_witness = shape_anthropic(&base, &params(), &config())
        .unwrap()
        .witness;

    // Only the system prompt differs.
    let different_prompt = ctx_preamble_only("be very helpful", &["read"]);
    let prompt_witness = shape_anthropic(&different_prompt, &params(), &config())
        .unwrap()
        .witness;
    assert_ne!(prompt_witness.system_digest, base_witness.system_digest);
    assert_eq!(prompt_witness.tools_digest, base_witness.tools_digest);
    assert_eq!(prompt_witness.params_digest, base_witness.params_digest);

    // Only a tool's description differs; the name stays the same.
    let different_tool_description = ctx_preamble_with_tools(
        "be helpful",
        vec![hephaestus_events::ToolSchemaSnapshot {
            name: "read".to_string(),
            description: "a very different description".to_string(),
            input_schema: serde_json::json!({"type": "object", "properties": {}}),
        }],
    );
    let tool_witness = shape_anthropic(&different_tool_description, &params(), &config())
        .unwrap()
        .witness;
    assert_ne!(tool_witness.tools_digest, base_witness.tools_digest);
    assert_eq!(tool_witness.system_digest, base_witness.system_digest);
    assert_eq!(tool_witness.params_digest, base_witness.params_digest);

    // Only the temperature differs.
    let mut hotter_params = params();
    hotter_params.temperature = Some(1.0);
    let params_witness = shape_anthropic(&base, &hotter_params, &config())
        .unwrap()
        .witness;
    assert_ne!(params_witness.params_digest, base_witness.params_digest);
    assert_eq!(params_witness.system_digest, base_witness.system_digest);
    assert_eq!(params_witness.tools_digest, base_witness.tools_digest);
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

#[test]
fn attribute_cache_break_table() {
    use hephaestus_providers::PrefixWitness;

    fn witness(
        model: &str,
        system: u64,
        tools: u64,
        params: u64,
        generation: u32,
    ) -> PrefixWitness {
        PrefixWitness {
            model: model.to_string(),
            system_digest: system,
            tools_digest: tools,
            params_digest: params,
            replace_generation: generation,
        }
    }

    let base = witness("m", 1, 1, 1, 0);

    // Row 1: a hit wins even when every digest differs.
    let all_different = witness("other", 9, 9, 9, 9);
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
    let model_changed = witness("different", 1, 1, 1, 0);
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

    // Row 5: system prompt changed.
    let system_changed = witness("m", 2, 1, 1, 0);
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
    let tools_changed = witness("m", 1, 2, 1, 0);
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

    // Row 7: history rewritten.
    let history_rewritten = witness("m", 1, 1, 1, 1);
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
    let params_changed = witness("m", 1, 1, 2, 0);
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

    let anthropic = shape_anthropic(&ctx, &params(), &config()).unwrap();
    assert!(anthropic.diagnostics.is_clean());
    assert_eq!(anthropic.diagnostics.detail(), None);

    let openai = shape_openai(&ctx, &params(), &config()).unwrap();
    assert!(openai.diagnostics.is_clean());
    assert_eq!(openai.diagnostics.detail(), None);
}

#[test]
fn divergence_detail_names_counts_and_reason() {
    let ctx = ctx_with_thinking();

    let anthropic = shape_anthropic(&ctx, &params(), &config()).unwrap();
    let detail = anthropic
        .diagnostics
        .detail()
        .expect("anthropic dropped an unsigned block");
    assert!(detail.contains('1'), "expected the count in {detail}");
    assert!(
        detail.to_lowercase().contains("signature"),
        "expected the reason in {detail}"
    );

    let openai = shape_openai(&ctx, &params(), &config()).unwrap();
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
