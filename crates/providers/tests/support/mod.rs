//! Fixture builders for the shaping test suite, plus the offline fixture-replay harness the
//! normalizer suites (Tasks 4, 5) use.
//!
//! The `ModelContext` builders are the only place in the crate allowed to name `EventLog`
//! (Global Constraint 1 of docs/plans/providers-crate-plan.md) — everything here is test code.
//! Each builder appends through `EventLog::append` and returns `events::project(&log)`.

// Five test binaries (shape, normalize_anthropic, normalize_openai, end_to_end, live) share this
// one module via `mod support;`, and each uses a different subset of it: `shape.rs` exercises
// the `ModelContext` builders directly, `normalize_anthropic.rs`/`normalize_openai.rs` use only
// the fixture-replay harness (`fixture`, `ChunkedReader`, `normalize_at_all_chunk_sizes`),
// `end_to_end.rs` and `live.rs` use a narrower slice again (e.g. `ctx_preamble_with_message`,
// `assert_terminality`). Per-binary dead-code analysis therefore flags real, used-elsewhere
// items in every binary that doesn't happen to use them — there is no subset of this file any
// single binary could keep without the allow (T6 acceptance criterion).
#![allow(dead_code)]

use hephaestus_events::{
    AssistantMessage, BlobBytes, BlobHash, BlobSource, ContentBlock, ErrorClass, EventBody,
    EventLog, JournalEvent, Lane, ModelContext, Preamble, SessionId, Shadow, ShadowCause, ShadowOp,
    ShadowReplacement, StepId, StopReason, SurfaceEvent, SurfaceKey, SystemPrompt, Timestamp,
    ToolCallId, ToolCallRef, ToolOutcome, ToolResult, ToolSchemaSnapshot, UserMessage, UserOrigin,
    project,
};
use hephaestus_providers::{ProviderError, ProviderEvent};
use std::collections::BTreeMap;
use std::io::Read;

// ---------------------------------------------------------------------------------------
// `BlobSource` fixture (Task 16, protocol-amendments-gui.md §2.6). Coordinator ruling: this
// fixture lands ONCE here, shared by `shape.rs` and `end_to_end.rs` — `core`'s `MemorySink` and
// `server`'s production `SessionStore` each have their own real implementor; a production crate
// does not export a test fixture.
// ---------------------------------------------------------------------------------------

/// A `BlobSource` that resolves exactly the hashes it was given, and nothing else — no
/// filesystem, no network, the same discipline `fixture()` above already keeps for SSE bytes.
/// `BTreeMap`, not `HashMap` (Global Constraint 16: no `HashMap` anywhere in this codebase, not
/// only where iteration order would currently matter).
#[derive(Default)]
pub struct FixtureBlobs(BTreeMap<BlobHash, BlobBytes>);

impl FixtureBlobs {
    /// An empty resolver: every hash is unresolved. What every test exercising the
    /// `image_dropped_unresolved` path uses.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Registers `hash` so `get(hash)` resolves to `base64`. The caller supplies base64
    /// pre-encoded, as a short hand-written literal: `providers`' tests may not depend on a
    /// `base64` crate any more than the crate itself may (Global Constraint 14 changes external
    /// dependencies in exactly one place in this plan, `server`) — `BlobBytes` carries base64
    /// text for exactly this reason (see its own doc comment in `hephaestus_events`).
    pub fn with(mut self, hash: BlobHash, base64: impl Into<String>) -> Self {
        self.0.insert(hash, BlobBytes(base64.into()));
        self
    }
}

impl BlobSource for FixtureBlobs {
    fn get(&self, hash: &BlobHash) -> Option<BlobBytes> {
        self.0.get(hash).cloned()
    }
}

// ---------------------------------------------------------------------------------------
// Fixture-replay harness (Task 4). Dialect-agnostic: used by both `normalize_anthropic.rs`
// and (Task 5) `normalize_openai.rs`.
// ---------------------------------------------------------------------------------------

/// Reads a fixture file byte-exactly. `path` is relative to `crates/providers/tests/fixtures/`.
pub fn fixture(path: &str) -> Vec<u8> {
    let full = format!("{}/tests/fixtures/{path}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&full).unwrap_or_else(|e| panic!("failed to read fixture {full}: {e}"))
}

/// Yields at most `chunk` bytes per `read`, so a fixture is replayed across arbitrary chunk
/// boundaries. Promoted here from Task 1 (`crates/providers/src/sse.rs`), where the type
/// duplicated this one for `sse.rs`'s own unit tests; chunk-boundary coverage for framing now
/// lives here, exercised transitively by every fixture test via `normalize_at_all_chunk_sizes`.
pub struct ChunkedReader<R: Read> {
    inner: R,
    chunk: usize,
}

impl<R: Read> ChunkedReader<R> {
    /// Wraps `inner`, capping every `read()` call at `chunk` bytes.
    pub fn new(inner: R, chunk: usize) -> Self {
        ChunkedReader { inner, chunk }
    }
}

impl<R: Read> Read for ChunkedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let limit = self.chunk.min(buf.len());
        self.inner.read(&mut buf[..limit])
    }
}

/// The chunk sizes every fixture test must pass at. 1 catches byte-at-a-time reassembly; 7 is
/// coprime with every frame length in the fixtures; `usize::MAX` is the whole file.
pub const CHUNK_SIZES: [usize; 5] = [1, 3, 7, 64, usize::MAX];

/// Structural terminality assertion (spec §3.1): a well-formed normalized sequence contains
/// **at most one** `Err`, and if present it is the LAST item; otherwise it contains **exactly
/// one** `Finished` and it is the last item. Any other shape — an `Err` buried mid-sequence, an
/// `Err` and a `Finished` both present, more than one of either, or a fully-drained sequence
/// with neither — is a defect: a turn that both failed and succeeded, or one that never
/// terminated at all.
///
/// Called from `normalize_at_all_chunk_sizes` for every chunk size of every fixture, in both
/// dialect suites, so the contract is checked structurally rather than remembered per-test (the
/// Task 5 review carry: `OpenAiNormalizer` violated exactly this before the fix — a malformed
/// tool call's `Err` landed behind further `Ok`s pushed by the same call chain).
pub fn assert_terminality(events: &[Result<ProviderEvent, ProviderError>]) {
    let err_positions: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(_, e)| e.is_err())
        .map(|(i, _)| i)
        .collect();
    let finished_positions: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e, Ok(ProviderEvent::Finished { .. })))
        .map(|(i, _)| i)
        .collect();

    assert!(
        err_positions.len() <= 1,
        "at most one Err allowed (spec §3.1): {events:?}"
    );
    assert!(
        finished_positions.len() <= 1,
        "at most one Finished allowed (spec §3.1): {events:?}"
    );

    match (err_positions.first(), finished_positions.first()) {
        (Some(_), Some(_)) => panic!(
            "a stream may not contain BOTH an Err and a Finished — a turn cannot both fail and \
             succeed (spec §3.1): {events:?}"
        ),
        (Some(&pos), None) => assert_eq!(
            pos,
            events.len() - 1,
            "Err must be the last item (spec §3.1): {events:?}"
        ),
        (None, Some(&pos)) => assert_eq!(
            pos,
            events.len() - 1,
            "Finished must be the last item (spec §3.1): {events:?}"
        ),
        (None, None) => panic!(
            "a fully-drained stream must end in either Err or Finished (spec §3.1): {events:?}"
        ),
    }
}

/// Runs `normalize` over `fixture` at every size in `CHUNK_SIZES`, asserts the terminality
/// contract (`assert_terminality`) holds at each size, asserts all five produce the identical
/// sequence, then returns it. **Every fixture test goes through this**, so chunk invariance AND
/// terminality are both structural rather than remembered.
pub fn normalize_at_all_chunk_sizes<'a, F, I>(
    bytes: &'a [u8],
    make: F,
) -> Vec<Result<ProviderEvent, ProviderError>>
where
    F: Fn(Box<dyn std::io::BufRead + 'a>) -> I,
    I: Iterator<Item = Result<ProviderEvent, ProviderError>>,
{
    let mut reference: Option<Vec<Result<ProviderEvent, ProviderError>>> = None;
    for chunk in CHUNK_SIZES {
        let reader = ChunkedReader::new(bytes, chunk);
        let buffered: Box<dyn std::io::BufRead + 'a> = Box::new(std::io::BufReader::new(reader));
        let events: Vec<Result<ProviderEvent, ProviderError>> = make(buffered).collect();
        assert_terminality(&events);
        match &reference {
            Some(expected) => assert_eq!(&events, expected, "mismatch at chunk size {chunk}"),
            None => reference = Some(events),
        }
    }
    reference.expect("CHUNK_SIZES is non-empty")
}

/// A tiny append helper: mints a fresh, monotonically increasing `Timestamp` per call so
/// fixture bodies below don't have to thread one through by hand.
struct Log {
    log: EventLog,
    ts: u64,
}

impl Log {
    fn new() -> Self {
        Self {
            log: EventLog::new(SessionId::new("s1")),
            ts: 0,
        }
    }

    fn push(&mut self, body: EventBody) {
        self.log.append(Timestamp(self.ts), body).unwrap();
        self.ts += 1;
    }

    fn finish(self) -> ModelContext {
        project(&self.log)
    }
}

fn tool_schema(name: &str) -> ToolSchemaSnapshot {
    ToolSchemaSnapshot {
        name: name.to_string(),
        description: format!("the {name} tool"),
        input_schema: serde_json::json!({"type": "object", "properties": {}}),
    }
}

fn preamble(prompt: &str, tools: Vec<ToolSchemaSnapshot>) -> EventBody {
    EventBody::Surface(SurfaceEvent::Preamble(Preamble {
        system_prompt: SystemPrompt(prompt.to_string()),
        tools,
    }))
}

fn user_message(step: StepId, slot: u16, origin: UserOrigin, text: &str) -> EventBody {
    EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
        step,
        slot,
        origin,
        content: vec![ContentBlock::text(text)],
    }))
}

fn dispatched(
    call: ToolCallId,
    step: StepId,
    slot: u16,
    name: &str,
    args: serde_json::Value,
) -> EventBody {
    EventBody::Journal(JournalEvent::ToolCallDispatched {
        call,
        step,
        slot,
        name: name.to_string(),
        args,
    })
}

fn tool_result_ok(call: ToolCallId, step: StepId, slot: u16, text: &str) -> EventBody {
    EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
        call,
        step,
        slot,
        outcome: ToolOutcome::Ok {
            content: vec![ContentBlock::text(text)],
        },
    }))
}

fn tool_result_failed(call: ToolCallId, step: StepId, slot: u16, message: &str) -> EventBody {
    EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
        call,
        step,
        slot,
        outcome: ToolOutcome::Failed {
            class: ErrorClass::ToolFailure,
            message: message.to_string(),
        },
    }))
}

/// A context with a preamble (system prompt + `n` tool schemas) and nothing else.
pub fn ctx_preamble_only(prompt: &str, tools: &[&str]) -> ModelContext {
    let mut log = Log::new();
    log.push(preamble(
        prompt,
        tools.iter().map(|t| tool_schema(t)).collect(),
    ));
    log.finish()
}

/// A context with a preamble whose tool schemas are supplied verbatim, plus one trailing
/// `UserMessage` (so shaping succeeds) — for tests that need to hold a tool's name fixed while
/// varying its description (or any other field).
pub fn ctx_preamble_with_tools(prompt: &str, tools: Vec<ToolSchemaSnapshot>) -> ModelContext {
    let step = StepId::new(0, 0);
    let mut log = Log::new();
    log.push(preamble(prompt, tools));
    log.push(user_message(step, 0, UserOrigin::Human, "hi"));
    log.finish()
}

/// An entirely empty log: no preamble, no nodes. `system_prompt()` is `None` and `tools()` is
/// empty — the projection of a log nothing has been appended to yet.
pub fn ctx_empty() -> ModelContext {
    Log::new().finish()
}

/// The events §9.1 turn: user message, assistant with two calls, two results, in slot order.
/// Call ids are `toolu_01ABCdef` (read, slot 0) and `call_xyz` (bash, slot 1) — deliberately
/// shaped like a real Anthropic id and a real OpenAI-compatible id, so the same fixture drives
/// the tool-use-id round-trip test in both dialects.
pub fn ctx_two_tool_turn() -> ModelContext {
    let read = ToolCallId::new("toolu_01ABCdef");
    let bash = ToolCallId::new("call_xyz");
    let step = StepId::new(0, 0);

    let mut log = Log::new();
    log.push(preamble(
        "you are a coding agent",
        vec![tool_schema("read"), tool_schema("bash")],
    ));
    log.push(user_message(
        step,
        0,
        UserOrigin::Human,
        "fix the failing test",
    ));
    log.push(EventBody::Surface(SurfaceEvent::AssistantMessage(
        AssistantMessage {
            step,
            content: vec![ContentBlock::text("let me check")],
            calls: vec![
                ToolCallRef {
                    id: read.clone(),
                    slot: 0,
                    name: "read".to_string(),
                    args: serde_json::json!({"path": "test.rs"}),
                },
                ToolCallRef {
                    id: bash.clone(),
                    slot: 1,
                    name: "bash".to_string(),
                    args: serde_json::json!({"cmd": "cargo test"}),
                },
            ],
            stop_reason: StopReason::ToolUse,
            source_deltas: vec![],
        },
    )));
    log.push(dispatched(
        read.clone(),
        step,
        0,
        "read",
        serde_json::json!({"path": "test.rs"}),
    ));
    log.push(dispatched(
        bash.clone(),
        step,
        1,
        "bash",
        serde_json::json!({"cmd": "cargo test"}),
    ));
    // Completion order per events §9.1: bash finishes first even though it was issued second.
    log.push(tool_result_ok(bash, step, 1, "test failed: assertion"));
    log.push(tool_result_ok(read, step, 0, "fn test() { ... }"));
    log.finish()
}

/// A turn whose prelude holds three consecutive `UserMessage`s (human, steer, follow-up),
/// exercising the coalescing rule.
pub fn ctx_multi_prelude() -> ModelContext {
    let step = StepId::new(0, 0);
    let mut log = Log::new();
    log.push(preamble("you are a coding agent", vec![]));
    log.push(user_message(step, 0, UserOrigin::Human, "start the task"));
    log.push(user_message(step, 1, UserOrigin::Steer, "actually wait"));
    log.push(user_message(step, 2, UserOrigin::FollowUp, "go ahead now"));
    log.finish()
}

/// A context containing a `Thinking` block with, and one without, a signature — both inside
/// the same assistant message, with the unsigned block listed FIRST in source order, so a test
/// asserting the signed block ends up first in the shaped output is exercising the reorder,
/// not merely preserving input order.
pub fn ctx_with_thinking() -> ModelContext {
    let step = StepId::new(0, 0);
    let mut log = Log::new();
    log.push(preamble("you are a coding agent", vec![]));
    log.push(EventBody::Surface(SurfaceEvent::AssistantMessage(
        AssistantMessage {
            step,
            content: vec![
                ContentBlock::Thinking {
                    text: "unsigned reasoning".to_string(),
                    signature: None,
                },
                ContentBlock::text("here is my answer"),
                ContentBlock::Thinking {
                    text: "signed reasoning".to_string(),
                    signature: Some("sig-abc123".to_string()),
                },
            ],
            calls: vec![],
            stop_reason: StopReason::EndTurn,
            source_deltas: vec![],
        },
    )));
    log.finish()
}

/// A `UserMessage` carrying text alongside an `Image` — protocol-amendments-gui.md §2.6's
/// shaping fixture. The hash `"deadbeef"` is deliberately never registered in any
/// `FixtureBlobs` this module builds, so a test that shapes this context with an EMPTY resolver
/// exercises `image_dropped_unresolved` on both dialects; a test that wants the RESOLVED path
/// instead builds its own `FixtureBlobs::empty().with(BlobHash::new("deadbeef"), ...)` and
/// passes that.
pub fn ctx_with_image() -> ModelContext {
    let step = StepId::new(0, 0);
    let mut log = Log::new();
    log.push(preamble("you are a coding agent", vec![]));
    log.push(EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
        step,
        slot: 0,
        origin: UserOrigin::Human,
        content: vec![
            ContentBlock::text("what is this a screenshot of?"),
            ContentBlock::Image {
                hash: BlobHash::new("deadbeef"),
                mime: "image/png".to_string(),
                width: 10,
                height: 10,
            },
        ],
    })));
    log.finish()
}

/// A single tool call whose `ToolResult` carries text alongside an `Image` (hash
/// `"toolresult-image"`, also never pre-registered) — protocol-amendments-gui.md §2.6: Anthropic
/// accepts an image inside `tool_result.content` with no special case, and the OpenAI-compatible
/// `tool` message has no image representation at all, so the same fixture drives both dialects'
/// tests for this position.
pub fn ctx_tool_result_with_image() -> ModelContext {
    let step = StepId::new(0, 0);
    let call = ToolCallId::new("toolu_img1");
    let mut log = Log::new();
    log.push(preamble(
        "you are a coding agent",
        vec![tool_schema("view")],
    ));
    log.push(user_message(step, 0, UserOrigin::Human, "what do you see?"));
    log.push(EventBody::Surface(SurfaceEvent::AssistantMessage(
        AssistantMessage {
            step,
            content: vec![ContentBlock::text("let me look")],
            calls: vec![ToolCallRef {
                id: call.clone(),
                slot: 0,
                name: "view".to_string(),
                args: serde_json::json!({}),
            }],
            stop_reason: StopReason::ToolUse,
            source_deltas: vec![],
        },
    )));
    log.push(dispatched(
        call.clone(),
        step,
        0,
        "view",
        serde_json::json!({}),
    ));
    log.push(EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
        call,
        step,
        slot: 0,
        outcome: ToolOutcome::Ok {
            content: vec![
                ContentBlock::text("here is the screenshot"),
                ContentBlock::Image {
                    hash: BlobHash::new("toolresult-image"),
                    mime: "image/png".to_string(),
                    width: 20,
                    height: 15,
                },
            ],
        },
    })));
    log.finish()
}

/// A `user` message carrying ONLY an `Image` — no text at all. Review-4 F5: pairs with
/// `FixtureBlobs::empty()` (the hash is never registered) to exercise the "image-only,
/// unresolvable" failure case the OpenAI message builder's string fallback targets: with
/// nothing to resolve and no text either, `content` must still come back as the plain string
/// form (whatever `openai_join_text` already produces for empty text), never `"content": []`.
pub fn ctx_image_only() -> ModelContext {
    let step = StepId::new(0, 0);
    let mut log = Log::new();
    log.push(preamble("you are a coding agent", vec![]));
    log.push(EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
        step,
        slot: 0,
        origin: UserOrigin::Human,
        content: vec![ContentBlock::Image {
            hash: BlobHash::new("deadbeef"),
            mime: "image/png".to_string(),
            width: 10,
            height: 10,
        }],
    })));
    log.finish()
}

/// A plain `AssistantMessage` (no tool calls) carrying text alongside an `Image` — review-4
/// F4: a well-behaved provider never emits an `Image` in the `assistant` position
/// (providers-crate.md §4.4), but a malformed or imported log can still contain one
/// structurally. Hash `"assistant-image"`, never pre-registered in any test's `FixtureBlobs` —
/// this fixture proves the block is dropped and counted BEFORE resolution is ever attempted,
/// not merely because the hash happens to be unresolvable.
pub fn ctx_assistant_message_with_image() -> ModelContext {
    let step = StepId::new(0, 0);
    let mut log = Log::new();
    log.push(preamble("you are a coding agent", vec![]));
    log.push(user_message(step, 0, UserOrigin::Human, "what do you see?"));
    log.push(EventBody::Surface(SurfaceEvent::AssistantMessage(
        AssistantMessage {
            step,
            content: vec![
                ContentBlock::text("here's a screenshot"),
                ContentBlock::Image {
                    hash: BlobHash::new("assistant-image"),
                    mime: "image/png".to_string(),
                    width: 20,
                    height: 15,
                },
            ],
            calls: vec![],
            stop_reason: StopReason::EndTurn,
            source_deltas: vec![],
        },
    )));
    log.finish()
}

/// One `Image` block for the OpenAI coalescing-merge fixtures below — same hash for every
/// caller (`"deadbeef"`, resolved by the tests' own `FixtureBlobs`); only the surrounding text
/// and message order vary between the four fixtures.
fn image_block() -> ContentBlock {
    ContentBlock::Image {
        hash: BlobHash::new("deadbeef"),
        mime: "image/png".to_string(),
        width: 4,
        height: 4,
    }
}

/// A SECOND, distinct image block — review-4 F3: `ctx_two_messages_both_images` used to give
/// both its messages `image_block()`'s own hash, so a bug that swapped the two images' order
/// through the coalescing merge (`extend`ing the new message's parts before the existing
/// one's, say) still passed every assertion — both images resolved to the same bytes either
/// way. A distinct hash/mime here makes the order load-bearing.
fn second_image_block() -> ContentBlock {
    ContentBlock::Image {
        hash: BlobHash::new("cafef00d"),
        mime: "image/jpeg".to_string(),
        width: 8,
        height: 8,
    }
}

/// Two prelude `UserMessage`s in one step: the FIRST carries text + an image (shapes to the
/// OpenAI array form), the SECOND is plain text (shapes to a string) — protocol-amendments-gui.md
/// §2.6's coalescing merge, array∥string order. Used by
/// `the_openai_coalescing_merge_handles_string_and_array_in_both_orders`.
pub fn ctx_two_messages_image_then_text() -> ModelContext {
    let step = StepId::new(0, 0);
    let mut log = Log::new();
    log.push(preamble("you are a coding agent", vec![]));
    log.push(EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
        step,
        slot: 0,
        origin: UserOrigin::Human,
        content: vec![ContentBlock::text("look at this"), image_block()],
    })));
    log.push(user_message(
        step,
        1,
        UserOrigin::FollowUp,
        "and read this too",
    ));
    log.finish()
}

/// The same two messages as `ctx_two_messages_image_then_text`, in the OPPOSITE order:
/// plain-text first, image-bearing second — the string∥array case.
pub fn ctx_two_messages_text_then_image() -> ModelContext {
    let step = StepId::new(0, 0);
    let mut log = Log::new();
    log.push(preamble("you are a coding agent", vec![]));
    log.push(user_message(step, 0, UserOrigin::Human, "read this too"));
    log.push(EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
        step,
        slot: 1,
        origin: UserOrigin::FollowUp,
        content: vec![ContentBlock::text("look at this"), image_block()],
    })));
    log.finish()
}

/// Two consecutive prelude `UserMessage`s, BOTH carrying text and an image — the array∥array
/// coalescing case, exercising "images kept in surface order" (protocol-amendments-gui.md
/// §2.6). The two images are DISTINCT (`image_block()` vs `second_image_block()`, review-4
/// F3): sharing one hash let a swapped-order bug through the coalescing merge pass silently,
/// since both images resolved to identical bytes either way.
pub fn ctx_two_messages_both_images() -> ModelContext {
    let step = StepId::new(0, 0);
    let mut log = Log::new();
    log.push(preamble("you are a coding agent", vec![]));
    log.push(EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
        step,
        slot: 0,
        origin: UserOrigin::Human,
        content: vec![ContentBlock::text("first"), image_block()],
    })));
    log.push(EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
        step,
        slot: 1,
        origin: UserOrigin::FollowUp,
        content: vec![ContentBlock::text("second"), second_image_block()],
    })));
    log.finish()
}

/// Two `ToolResult`s in step `(0,0)`, followed by a `UserMessage` in the next step's prelude —
/// exercises coalescing across a step boundary and gives the rolling breakpoint a
/// non-highest-step node to land on.
///
/// No tool catalog: with `tools` empty, the frozen-preamble breakpoint has nowhere to land
/// but the `system` block, so the whole body carries exactly two `cache_control` markers
/// (system, and the rolling suffix) — keeping the count in
/// `anthropic_rolling_breakpoint_is_before_current_step` unambiguous.
pub fn ctx_results_then_next_step_prelude() -> ModelContext {
    let step0 = StepId::new(0, 0);
    let step1 = StepId::new(0, 1);
    let read = ToolCallId::new("toolu_read");
    let bash = ToolCallId::new("toolu_bash");

    let mut log = Log::new();
    log.push(preamble("you are a coding agent", vec![]));
    log.push(user_message(
        step0,
        0,
        UserOrigin::Human,
        "fix the failing test",
    ));
    log.push(EventBody::Surface(SurfaceEvent::AssistantMessage(
        AssistantMessage {
            step: step0,
            content: vec![ContentBlock::text("let me check")],
            calls: vec![
                ToolCallRef {
                    id: read.clone(),
                    slot: 0,
                    name: "read".to_string(),
                    args: serde_json::json!({"path": "test.rs"}),
                },
                ToolCallRef {
                    id: bash.clone(),
                    slot: 1,
                    name: "bash".to_string(),
                    args: serde_json::json!({"cmd": "cargo test"}),
                },
            ],
            stop_reason: StopReason::ToolUse,
            source_deltas: vec![],
        },
    )));
    log.push(dispatched(
        read.clone(),
        step0,
        0,
        "read",
        serde_json::json!({"path": "test.rs"}),
    ));
    log.push(dispatched(
        bash.clone(),
        step0,
        1,
        "bash",
        serde_json::json!({"cmd": "cargo test"}),
    ));
    log.push(tool_result_ok(read, step0, 0, "fn test() { ... }"));
    log.push(tool_result_ok(bash, step0, 1, "test failed: assertion"));
    log.push(user_message(
        step1,
        0,
        UserOrigin::FollowUp,
        "continue please",
    ));
    log.finish()
}

/// A `UserMessage` whose content is `[Text(""), Text("hello")]` — the empty block must be
/// dropped while the node itself survives with the remaining block.
pub fn ctx_user_message_with_empty_text() -> ModelContext {
    let step = StepId::new(0, 0);
    let mut log = Log::new();
    log.push(preamble("you are a coding agent", vec![]));
    log.push(EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
        step,
        slot: 0,
        origin: UserOrigin::Human,
        content: vec![ContentBlock::text(""), ContentBlock::text("hello")],
    })));
    log.finish()
}

/// A context with a preamble (system prompt + `tools`) and a single trailing `UserMessage` —
/// the minimal NON-EMPTY context. For tests that need to assert on `system`/`tools` shaping
/// without the "no nodes" `InvalidRequest` path or multi-message coalescing getting in the way.
pub fn ctx_preamble_with_message(prompt: &str, tools: &[&str], text: &str) -> ModelContext {
    let step = StepId::new(0, 0);
    let mut log = Log::new();
    log.push(preamble(
        prompt,
        tools.iter().map(|t| tool_schema(t)).collect(),
    ));
    log.push(user_message(step, 0, UserOrigin::Human, text));
    log.finish()
}

/// A preamble whose system prompt is the EMPTY STRING, plus a trailing node — for asserting
/// that `SystemPrompt("")` omits `system` exactly as `None` does (spec §4.1–§4.2).
pub fn ctx_empty_system_prompt_with_message(text: &str) -> ModelContext {
    let step = StepId::new(0, 0);
    let mut log = Log::new();
    log.push(preamble("", vec![]));
    log.push(user_message(step, 0, UserOrigin::Human, text));
    log.finish()
}

/// Like `ctx_results_then_next_step_prelude`, but with a NON-EMPTY tool catalog — the
/// configuration every real request has: tool catalog, system prompt, and settled history all
/// present at once, so all three `cache_control` markers are exercised together.
pub fn ctx_tools_then_next_step_prelude() -> ModelContext {
    let step0 = StepId::new(0, 0);
    let step1 = StepId::new(0, 1);
    let read = ToolCallId::new("toolu_read");
    let bash = ToolCallId::new("toolu_bash");

    let mut log = Log::new();
    log.push(preamble(
        "you are a coding agent",
        vec![tool_schema("read"), tool_schema("bash")],
    ));
    log.push(user_message(
        step0,
        0,
        UserOrigin::Human,
        "fix the failing test",
    ));
    log.push(EventBody::Surface(SurfaceEvent::AssistantMessage(
        AssistantMessage {
            step: step0,
            content: vec![ContentBlock::text("let me check")],
            calls: vec![
                ToolCallRef {
                    id: read.clone(),
                    slot: 0,
                    name: "read".to_string(),
                    args: serde_json::json!({"path": "test.rs"}),
                },
                ToolCallRef {
                    id: bash.clone(),
                    slot: 1,
                    name: "bash".to_string(),
                    args: serde_json::json!({"cmd": "cargo test"}),
                },
            ],
            stop_reason: StopReason::ToolUse,
            source_deltas: vec![],
        },
    )));
    log.push(dispatched(
        read.clone(),
        step0,
        0,
        "read",
        serde_json::json!({"path": "test.rs"}),
    ));
    log.push(dispatched(
        bash.clone(),
        step0,
        1,
        "bash",
        serde_json::json!({"cmd": "cargo test"}),
    ));
    log.push(tool_result_ok(read, step0, 0, "fn test() { ... }"));
    log.push(tool_result_ok(bash, step0, 1, "test failed: assertion"));
    log.push(user_message(
        step1,
        0,
        UserOrigin::FollowUp,
        "continue please",
    ));
    log.finish()
}

/// Two adjacent `Assistant` nodes (consecutive steps, nothing between them) — unreachable from
/// `core`'s v1 loop, but coalescing still applies structurally, and the wire validates thinking
/// hoisting at the MESSAGE level. Each node carries a thinking block and a text block, in an
/// order chosen so a test asserting the hoisted order is exercising the reorder rather than
/// merely preserving input order.
pub fn ctx_two_adjacent_assistants_with_thinking() -> ModelContext {
    let step0 = StepId::new(0, 0);
    let step1 = StepId::new(0, 1);
    let mut log = Log::new();
    log.push(preamble("you are a coding agent", vec![]));
    log.push(EventBody::Surface(SurfaceEvent::AssistantMessage(
        AssistantMessage {
            step: step0,
            content: vec![
                ContentBlock::Thinking {
                    text: "reasoning a".to_string(),
                    signature: Some("sig-a".to_string()),
                },
                ContentBlock::text("answer a"),
            ],
            calls: vec![],
            stop_reason: StopReason::EndTurn,
            source_deltas: vec![],
        },
    )));
    log.push(EventBody::Surface(SurfaceEvent::AssistantMessage(
        AssistantMessage {
            step: step1,
            content: vec![
                ContentBlock::text("answer b"),
                ContentBlock::Thinking {
                    text: "reasoning b".to_string(),
                    signature: Some("sig-b".to_string()),
                },
            ],
            calls: vec![],
            stop_reason: StopReason::EndTurn,
            source_deltas: vec![],
        },
    )));
    log.finish()
}

/// A single tool call whose result failed — for asserting the error flag / `"Error: "` prefix.
pub fn ctx_with_error_result() -> ModelContext {
    let step = StepId::new(0, 0);
    let call = ToolCallId::new("toolu_err1");
    let mut log = Log::new();
    log.push(preamble(
        "you are a coding agent",
        vec![tool_schema("bash")],
    ));
    log.push(user_message(step, 0, UserOrigin::Human, "run the tests"));
    log.push(EventBody::Surface(SurfaceEvent::AssistantMessage(
        AssistantMessage {
            step,
            content: vec![ContentBlock::text("running now")],
            calls: vec![ToolCallRef {
                id: call.clone(),
                slot: 0,
                name: "bash".to_string(),
                args: serde_json::json!({"cmd": "cargo test"}),
            }],
            stop_reason: StopReason::ToolUse,
            source_deltas: vec![],
        },
    )));
    log.push(dispatched(
        call.clone(),
        step,
        0,
        "bash",
        serde_json::json!({"cmd": "cargo test"}),
    ));
    log.push(tool_result_failed(call, step, 0, "command exited 1"));
    log.finish()
}

/// A single assistant turn that issues a tool call and produces NO text — for asserting
/// OpenAI's `"content": null` shape (never `""`) on a tool-call-only assistant message.
pub fn ctx_tool_call_only_assistant() -> ModelContext {
    let step = StepId::new(0, 0);
    let call = ToolCallId::new("call_only");
    let mut log = Log::new();
    log.push(preamble(
        "you are a coding agent",
        vec![tool_schema("bash")],
    ));
    log.push(user_message(step, 0, UserOrigin::Human, "run the tests"));
    log.push(EventBody::Surface(SurfaceEvent::AssistantMessage(
        AssistantMessage {
            step,
            content: vec![],
            calls: vec![ToolCallRef {
                id: call.clone(),
                slot: 0,
                name: "bash".to_string(),
                args: serde_json::json!({"cmd": "cargo test"}),
            }],
            stop_reason: StopReason::ToolUse,
            source_deltas: vec![],
        },
    )));
    log.push(dispatched(
        call.clone(),
        step,
        0,
        "bash",
        serde_json::json!({"cmd": "cargo test"}),
    ));
    log.push(tool_result_ok(call, step, 0, "ok"));
    log.finish()
}

/// Appends `turns` complete step-turns to `log`: each is a `UserMessage` (plain text) followed
/// by an `AssistantMessage` (plain text, no tool calls). Turn `i` occupies step `(0, i)`.
fn push_n_turns(log: &mut Log, turns: u32) {
    for i in 0..turns {
        let step = StepId::new(0, i);
        log.push(user_message(
            step,
            0,
            UserOrigin::Human,
            &format!("turn {i}"),
        ));
        log.push(EventBody::Surface(SurfaceEvent::AssistantMessage(
            AssistantMessage {
                step,
                content: vec![ContentBlock::text(format!("reply {i}"))],
                calls: vec![],
                stop_reason: StopReason::EndTurn,
                source_deltas: vec![],
            },
        )));
    }
}

/// A context with `turns` complete step-turns (see `push_n_turns`). The exact turn shape
/// doesn't matter for the witness `message_digests` tests that use this — only that there is
/// settled history to grow, rewrite, or leave untouched.
pub fn ctx_n_turns(turns: u32) -> ModelContext {
    let mut log = Log::new();
    log.push(preamble("you are a coding agent", vec![]));
    push_n_turns(&mut log, turns);
    log.finish()
}

/// `ctx_n_turns(turns)`, but step 0's `UserMessage` is superseded by a `Shadow` with
/// DIFFERENT VISIBLE text — a genuine compaction-style rewrite. Used by
/// `witness_message_digests_diverge_under_compaction`: shaping this diverges from
/// `ctx_n_turns(turns)` at the message index step 0 occupies.
pub fn ctx_n_turns_with_step_0_rewritten(turns: u32) -> ModelContext {
    let mut log = Log::new();
    log.push(preamble("you are a coding agent", vec![]));
    push_n_turns(&mut log, turns);
    log.push(EventBody::Surface(SurfaceEvent::Shadow(Shadow {
        op: ShadowOp::Supersede {
            target: SurfaceKey::node(StepId::new(0, 0), Lane::Prelude, 0),
        },
        replacement: ShadowReplacement::User {
            content: vec![ContentBlock::text("a summary replacing turn 0 entirely")],
        },
        cause: ShadowCause::Summary {
            model: "claude-x".to_string(),
            tokens_before: 100,
            tokens_after: 10,
        },
    })));
    log.finish()
}

/// `ctx_n_turns(turns)`, but step 0's `UserMessage` is superseded by a `Shadow` whose
/// replacement content is BYTE-DIFFERENT from the original only in an extra unsigned
/// `Thinking` block — content that Anthropic shaping drops regardless of whether it is present.
/// Used by `dropped_content_does_not_move_a_digest`: shaping this and `ctx_n_turns(turns)` must
/// produce byte-identical `message_digests`.
pub fn ctx_n_turns_with_dropped_content_shadow(turns: u32) -> ModelContext {
    let mut log = Log::new();
    log.push(preamble("you are a coding agent", vec![]));
    push_n_turns(&mut log, turns);
    log.push(EventBody::Surface(SurfaceEvent::Shadow(Shadow {
        op: ShadowOp::Supersede {
            target: SurfaceKey::node(StepId::new(0, 0), Lane::Prelude, 0),
        },
        replacement: ShadowReplacement::User {
            content: vec![
                ContentBlock::Thinking {
                    text: "an unsigned thought nobody sees".to_string(),
                    signature: None,
                },
                ContentBlock::text("turn 0"),
            ],
        },
        cause: ShadowCause::Pruning { nodes_pruned: 1 },
    })));
    log.finish()
}

/// `ctx_n_turns(turns)`, but the LAST turn's assistant reply text differs — a change confined
/// to the current (highest) step. Used by `witness_excludes_post_breakpoint_messages`: shaping
/// this and `ctx_n_turns(turns)` must produce identical `message_digests`, because the current
/// step never enters the cacheable region.
pub fn ctx_n_turns_with_current_step_changed(turns: u32) -> ModelContext {
    assert!(turns > 0, "need at least one turn to change");
    let mut log = Log::new();
    log.push(preamble("you are a coding agent", vec![]));
    push_n_turns(&mut log, turns - 1);
    let step = StepId::new(0, turns - 1);
    log.push(user_message(
        step,
        0,
        UserOrigin::Human,
        &format!("turn {}", turns - 1),
    ));
    log.push(EventBody::Surface(SurfaceEvent::AssistantMessage(
        AssistantMessage {
            step,
            content: vec![ContentBlock::text("a completely different reply")],
            calls: vec![],
            stop_reason: StopReason::EndTurn,
            source_deltas: vec![],
        },
    )));
    log.finish()
}
