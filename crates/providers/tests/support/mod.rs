//! Fixture builders for the shaping test suite.
//!
//! This is the only place in the crate allowed to name `EventLog` (Global Constraint 1 of
//! docs/plans/providers-crate-plan.md) — everything here is test code. Each builder appends
//! through `EventLog::append` and returns `events::project(&log)`.

#![allow(dead_code)]

use hephaestus_events::{
    AssistantMessage, ContentBlock, ErrorClass, EventBody, EventLog, JournalEvent, ModelContext,
    Preamble, SessionId, StepId, StopReason, SurfaceEvent, SystemPrompt, Timestamp, ToolCallId,
    ToolCallRef, ToolOutcome, ToolResult, ToolSchemaSnapshot, UserMessage, UserOrigin, project,
};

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

/// A context with a preamble whose tool schemas are supplied verbatim — for tests that need
/// to hold a tool's name fixed while varying its description (or any other field).
pub fn ctx_preamble_with_tools(prompt: &str, tools: Vec<ToolSchemaSnapshot>) -> ModelContext {
    let mut log = Log::new();
    log.push(preamble(prompt, tools));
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
