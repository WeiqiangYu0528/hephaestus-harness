//! Live provider tests: real network calls against real endpoints (plan Task 6).
//!
//! Every test here is `#[ignore]`d **and** env-gated, so `cargo test -- --ignored` on a machine
//! with no key skips LOUDLY (a printed reason on stderr) rather than failing or silently
//! passing. `std::env` is read HERE ONLY — this is test code, not `crates/providers/src/`, which
//! the acceptance grep gate forbids from touching the environment at all.
//!
//! These tests assert the SHAPE of the sequence, never its content: a live model's wording is
//! not this crate's business to pin.

mod support;

use hephaestus_providers::{
    AnthropicProvider, OpenAiProvider, Provider, ProviderConfig, ProviderEvent, RequestParams,
    TransportConfig, UreqTransport, attribute_cache_break,
};
use support::{FixtureBlobs, assert_terminality, ctx_preamble_with_message};

/// Returns `None` and prints why when the gate is closed. Live tests call this first and
/// `return` on `None` — a missing key is not a test failure, and a silent skip is not a pass.
///
/// Gate: `HEPH_LIVE_PROVIDER_TESTS=1` AND `env_key` is set and non-empty.
///
/// Named for what it actually builds (T6.6): the returned `ProviderConfig` is shaped for the
/// Anthropic endpoint specifically (`name`, `base_url`). `live_openai_config` below reuses this
/// for its env-gating and credential plumbing, then overwrites both of those fields for its own
/// endpoint — it does not get a config that is dialect-neutral by construction.
fn live_anthropic_config(env_key: &str) -> Option<ProviderConfig> {
    match std::env::var("HEPH_LIVE_PROVIDER_TESTS") {
        Ok(value) if value == "1" => {}
        _ => {
            eprintln!(
                "SKIPPED (live): HEPH_LIVE_PROVIDER_TESTS is not set to \"1\" -- \
                 set it to opt into live provider tests"
            );
            return None;
        }
    }

    let api_key = match std::env::var(env_key) {
        Ok(value) if !value.is_empty() => value,
        Ok(_) => {
            eprintln!("SKIPPED (live): {env_key} is set but empty");
            return None;
        }
        Err(_) => {
            eprintln!(
                "SKIPPED (live): {env_key} is not set -- live provider tests need a real \
                 credential"
            );
            return None;
        }
    };

    Some(ProviderConfig {
        name: "live-anthropic".to_string(),
        base_url: "https://api.anthropic.com".to_string(),
        api_key,
        extra_headers: vec![],
    })
}

/// Like `live_anthropic_config` — same gate, same env-var-presence plumbing — plus
/// `HEPH_OPENAI_BASE_URL` for the endpoint (§10 Q3: the point of the generic dialect is that a
/// local llama.cpp can be pointed at with two environment variables). Overwrites `name` and
/// `base_url` on the borrowed config; see `live_anthropic_config`'s doc comment.
fn live_openai_config() -> Option<ProviderConfig> {
    let mut config = live_anthropic_config("HEPH_OPENAI_API_KEY")?;
    match std::env::var("HEPH_OPENAI_BASE_URL") {
        Ok(url) if !url.is_empty() => {
            config.name = "live-openai-compatible".to_string();
            config.base_url = url;
            Some(config)
        }
        Ok(_) => {
            eprintln!("SKIPPED (live): HEPH_OPENAI_BASE_URL is set but empty");
            None
        }
        Err(_) => {
            eprintln!(
                "SKIPPED (live): HEPH_OPENAI_BASE_URL is not set -- point it at a running \
                 OpenAI-compatible server"
            );
            None
        }
    }
}

/// No incident to cite (spec §6): these numbers exist only so a live test that genuinely hangs
/// fails eventually, not to tune anything `crates/providers/src` ships.
fn live_transport() -> UreqTransport {
    UreqTransport::new(TransportConfig {
        connect_timeout_ms: 5_000,
        response_timeout_ms: 30_000,
    })
}

/// A one-tool catalog (`read`) and a request that should provoke exactly one call to it.
fn one_tool_ctx() -> hephaestus_events::ModelContext {
    ctx_preamble_with_message(
        "You are a coding agent with exactly one tool available: `read`, which reads a file \
         by path. When asked to read a file, you MUST call the tool -- never answer from \
         memory or invent file contents.",
        &["read"],
        "Please read the file at path \"README.md\".",
    )
}

fn asserts_one_tool_call_shape(
    events: &[Result<ProviderEvent, hephaestus_providers::ProviderError>],
) {
    assert_terminality(events);
    assert!(
        matches!(
            events.first(),
            Some(Ok(ProviderEvent::MessageStarted { .. }))
        ),
        "must start with MessageStarted: {events:?}"
    );
    assert!(
        matches!(events.last(), Some(Ok(ProviderEvent::Finished { .. }))),
        "must end with Finished (terminality contract, spec §3.1): {events:?}"
    );
    let tool_calls: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Ok(ProviderEvent::ToolCallParsed { call, .. }) => Some(call),
            _ => None,
        })
        .collect();
    assert!(
        !tool_calls.is_empty(),
        "expected at least one ToolCallParsed: {events:?}"
    );
    assert!(
        tool_calls.iter().any(|call| call.slot == 0),
        "expected a call at slot 0: {events:?}"
    );
}

// ---------------------------------------------------------------------------------------
// 8. One live Anthropic turn: shape only, never content.
// ---------------------------------------------------------------------------------------

#[test]
#[ignore]
fn live_anthropic_one_turn() {
    let Some(config) = live_anthropic_config("ANTHROPIC_API_KEY") else {
        return;
    };
    let provider = AnthropicProvider::new(config, live_transport());
    let ctx = one_tool_ctx();
    let params = RequestParams {
        model: "claude-3-5-haiku-20241022".to_string(),
        max_output_tokens: 256,
        temperature: None,
        top_p: None,
        stop_sequences: vec![],
        reasoning_effort: None,
    };

    let shaped = provider
        .shape(&ctx, &params, &FixtureBlobs::empty())
        .expect("shape succeeds");
    let events: Vec<_> = provider.stream(&shaped).expect("stream opens").collect();

    asserts_one_tool_call_shape(&events);
}

// ---------------------------------------------------------------------------------------
// 9. The cache-prefix invariant's only live prover (design.md 2.7).
// ---------------------------------------------------------------------------------------

#[test]
#[ignore]
fn live_anthropic_cache_prefix_hits_on_second_request() {
    let Some(config) = live_anthropic_config("ANTHROPIC_API_KEY") else {
        return;
    };
    let provider = AnthropicProvider::new(config, live_transport());
    let ctx = one_tool_ctx();
    let params = RequestParams {
        model: "claude-3-5-haiku-20241022".to_string(),
        max_output_tokens: 256,
        temperature: None,
        top_p: None,
        stop_sequences: vec![],
        reasoning_effort: None,
    };

    let shaped_first = provider
        .shape(&ctx, &params, &FixtureBlobs::empty())
        .expect("shape succeeds");
    let events_first: Vec<_> = provider
        .stream(&shaped_first)
        .expect("first stream opens")
        .collect();
    asserts_one_tool_call_shape(&events_first);

    let shaped_second = provider
        .shape(&ctx, &params, &FixtureBlobs::empty())
        .expect("shape succeeds");
    assert_eq!(
        shaped_second.witness, shaped_first.witness,
        "shaping the same context+params twice must witness identically"
    );
    let events_second: Vec<_> = provider
        .stream(&shaped_second)
        .expect("second stream opens")
        .collect();
    asserts_one_tool_call_shape(&events_second);

    let Some(Ok(ProviderEvent::Finished { cache, .. })) = events_second.last() else {
        panic!("expected Finished as the last event: {events_second:?}");
    };
    assert!(
        cache.hit,
        "the second identical request must report cache.hit == true (design.md 2.7)"
    );

    let break_reason = attribute_cache_break(
        Some(&shaped_first.witness),
        &shaped_second.witness,
        *cache,
        false,
    );
    assert_eq!(
        break_reason, None,
        "a cache hit must attribute no break reason (attribute_cache_break rule 1)"
    );
}

// ---------------------------------------------------------------------------------------
// 10. One live turn against a generic OpenAI-compatible endpoint: same shape assertions.
// ---------------------------------------------------------------------------------------

#[test]
#[ignore]
fn live_openai_compatible_one_turn() {
    let Some(config) = live_openai_config() else {
        return;
    };
    let provider = OpenAiProvider::new(config, live_transport());
    let ctx = one_tool_ctx();
    // `HEPH_OPENAI_MODEL` because servers differ: llama.cpp ignores the model name entirely,
    // while Ollama and LM Studio require the exact tag they have loaded.
    let model = std::env::var("HEPH_OPENAI_MODEL").unwrap_or_else(|_| "local-model".to_string());
    let params = RequestParams {
        model,
        max_output_tokens: 256,
        temperature: None,
        top_p: None,
        stop_sequences: vec![],
        reasoning_effort: None,
    };

    let shaped = provider
        .shape(&ctx, &params, &FixtureBlobs::empty())
        .expect("shape succeeds");
    let events: Vec<_> = provider.stream(&shaped).expect("stream opens").collect();

    asserts_one_tool_call_shape(&events);
}
