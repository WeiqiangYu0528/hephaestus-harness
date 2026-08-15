//! Integration tests: the four worked examples from docs/design/events-crate.md §9.
//!
//! These are the acceptance evidence for the whole `events` crate. Every log here is
//! built purely through `EventLog::append`, exactly as `server`'s replay path will build
//! one, and every assertion goes through `project()` — never at a private field.

use hephaestus_events::*;

/// Mints increasing `Timestamp`s so call sites don't have to. `Timestamp` carries no
/// ordering invariant in `append`, so the exact values never matter to the assertions —
/// only that `append` succeeds.
struct Clock(u64);

impl Clock {
    fn new() -> Self {
        Clock(0)
    }

    fn append(&mut self, log: &mut EventLog, body: EventBody) -> Seq {
        let seq = log.append(Timestamp(self.0), body).unwrap();
        self.0 += 1;
        seq
    }
}

fn preamble_event(system_prompt: &str) -> EventBody {
    EventBody::Surface(SurfaceEvent::Preamble(Preamble {
        system_prompt: SystemPrompt(system_prompt.to_string()),
        tools: vec![
            ToolSchemaSnapshot {
                name: "read".to_string(),
                description: "reads a file".to_string(),
                input_schema: serde_json::json!({}),
            },
            ToolSchemaSnapshot {
                name: "bash".to_string(),
                description: "runs a shell command".to_string(),
                input_schema: serde_json::json!({}),
            },
        ],
    }))
}

fn user_event(step: (u32, u32), slot: u16, origin: UserOrigin, text: &str) -> EventBody {
    EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
        step: StepId::new(step.0, step.1),
        slot,
        origin,
        content: vec![ContentBlock::text(text)],
    }))
}

fn assistant_event(step: (u32, u32), calls: Vec<ToolCallRef>, text: &str) -> EventBody {
    let stop_reason = if calls.is_empty() {
        StopReason::EndTurn
    } else {
        StopReason::ToolUse
    };
    EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
        step: StepId::new(step.0, step.1),
        content: vec![ContentBlock::text(text)],
        calls,
        stop_reason,
        source_deltas: vec![],
    }))
}

fn call_ref(id: &str, slot: u16, name: &str) -> ToolCallRef {
    ToolCallRef {
        id: ToolCallId::new(id),
        slot,
        name: name.to_string(),
        args: serde_json::json!({}),
    }
}

fn dispatched_event(id: &str, step: (u32, u32), slot: u16, name: &str) -> EventBody {
    EventBody::Journal(JournalEvent::ToolCallDispatched {
        call: ToolCallId::new(id),
        step: StepId::new(step.0, step.1),
        slot,
        name: name.to_string(),
        args: serde_json::json!({}),
    })
}

fn skipped_event(id: &str, step: (u32, u32), slot: u16, reason: SyntheticReason) -> EventBody {
    EventBody::Journal(JournalEvent::ToolCallSkipped {
        call: ToolCallId::new(id),
        step: StepId::new(step.0, step.1),
        slot,
        reason,
    })
}

fn tool_result_ok_event(id: &str, step: (u32, u32), slot: u16, text: &str) -> EventBody {
    EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
        call: ToolCallId::new(id),
        step: StepId::new(step.0, step.1),
        slot,
        outcome: ToolOutcome::Ok {
            content: vec![ContentBlock::text(text)],
        },
    }))
}

fn tool_result_synthetic_event(
    id: &str,
    step: (u32, u32),
    slot: u16,
    reason: SyntheticReason,
    message: &str,
) -> EventBody {
    EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
        call: ToolCallId::new(id),
        step: StepId::new(step.0, step.1),
        slot,
        outcome: ToolOutcome::Synthetic {
            reason,
            message: message.to_string(),
        },
    }))
}

/// Appends a plain `UserMessage` + `AssistantMessage` pair at `step`, with no tool calls.
fn step_pair(log: &mut EventLog, clock: &mut Clock, step: u32, text: &str) {
    clock.append(log, user_event((0, step), 0, UserOrigin::Human, text));
    clock.append(log, assistant_event((0, step), vec![], "ack"));
}

const SYSTEM_PROMPT_TEXT: &str = "you are a careful coding agent";

/// Steps 0..=4, each a plain user/assistant pair, followed by a `Shadow::Replace` over
/// `(0,0)..=(0,3)` — the setup shared by the compaction worked examples (§9.3).
fn base_with_first_compaction() -> EventLog {
    let mut log = EventLog::new(SessionId::new("s1"));
    let mut clock = Clock::new();
    clock.append(&mut log, preamble_event(SYSTEM_PROMPT_TEXT));
    for step in 0..4u32 {
        step_pair(&mut log, &mut clock, step, "message");
    }
    step_pair(&mut log, &mut clock, 4, "still going");

    let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 3)).unwrap();
    clock.append(
        &mut log,
        EventBody::Surface(SurfaceEvent::Shadow(Shadow {
            op: ShadowOp::Replace { range },
            replacement: ShadowReplacement::User {
                content: vec![ContentBlock::text("<pruned 4 steps: ...>")],
            },
            cause: ShadowCause::Pruning { nodes_pruned: 8 },
        })),
    );
    log
}

/// The §9.2 log: `read` dispatched and completed, `bash` steered away, then the steer
/// message lands as a `UserMessage` in the next step.
fn steered_away_log() -> EventLog {
    let mut log = EventLog::new(SessionId::new("s1"));
    let mut clock = Clock::new();
    clock.append(&mut log, preamble_event(SYSTEM_PROMPT_TEXT));
    clock.append(
        &mut log,
        assistant_event(
            (0, 0),
            vec![call_ref("read", 0, "read"), call_ref("bash", 1, "bash")],
            "on it",
        ),
    );
    clock.append(&mut log, dispatched_event("read", (0, 0), 0, "read"));
    clock.append(
        &mut log,
        EventBody::Journal(JournalEvent::SteeringEnqueued {
            item: SteerItemId::new("s1"),
            channel: SteerChannel::Steer,
            drain: DrainMode::OneAtATime,
            content: vec![ContentBlock::text("check the fixtures first")],
        }),
    );
    clock.append(
        &mut log,
        skipped_event("bash", (0, 0), 1, SyntheticReason::SteeredAway),
    );
    clock.append(
        &mut log,
        tool_result_synthetic_event(
            "bash",
            (0, 0),
            1,
            SyntheticReason::SteeredAway,
            "Skipped due to a queued user message.",
        ),
    );
    clock.append(
        &mut log,
        tool_result_ok_event("read", (0, 0), 0, "fn foo() { ... }"),
    );
    clock.append(
        &mut log,
        EventBody::Journal(JournalEvent::StepEnded {
            step: StepId::new(0, 0),
        }),
    );
    clock.append(
        &mut log,
        EventBody::Journal(JournalEvent::StepStarted {
            step: StepId::new(0, 1),
        }),
    );
    let steer_seq = clock.append(
        &mut log,
        user_event((0, 1), 0, UserOrigin::Steer, "check the fixtures first"),
    );
    clock.append(
        &mut log,
        EventBody::Journal(JournalEvent::SteeringDrained {
            item: SteerItemId::new("s1"),
            into: steer_seq,
        }),
    );
    log
}

#[test]
fn overlapped_tool_calls_are_shown_in_model_order() {
    let mut log = EventLog::new(SessionId::new("s1"));
    let mut clock = Clock::new();
    clock.append(&mut log, preamble_event(SYSTEM_PROMPT_TEXT));
    clock.append(
        &mut log,
        user_event((0, 0), 0, UserOrigin::Human, "fix the failing test"),
    );
    clock.append(
        &mut log,
        assistant_event(
            (0, 0),
            vec![call_ref("read", 0, "read"), call_ref("bash", 1, "bash")],
            "on it",
        ),
    );
    clock.append(&mut log, dispatched_event("read", (0, 0), 0, "read"));
    clock.append(&mut log, dispatched_event("bash", (0, 0), 1, "bash"));
    // `bash` is dispatched second (it's slot 1) but its result is LOGGED first.
    clock.append(
        &mut log,
        tool_result_ok_event("bash", (0, 0), 1, "tests still failing"),
    );
    clock.append(
        &mut log,
        tool_result_ok_event("read", (0, 0), 0, "fn foo() { ... }"),
    );

    let context = project(&log);
    let keys: Vec<SurfaceKey> = context.nodes().iter().map(|n| n.key()).collect();
    assert_eq!(
        keys,
        vec![
            SurfaceKey::node(StepId::new(0, 0), Lane::Prelude, 0),
            SurfaceKey::node(StepId::new(0, 0), Lane::Assistant, 0),
            SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0),
            SurfaceKey::node(StepId::new(0, 0), Lane::Results, 1),
        ]
    );

    match context.nodes()[2].body() {
        NodeBody::ToolResult { call, .. } => assert_eq!(call, &ToolCallId::new("read")),
        other => panic!("expected a ToolResult node at Results/0, got {other:?}"),
    }
}

#[test]
fn projection_is_permutation_invariant() {
    fn build(order: [&str; 2], approval_after_results: bool) -> EventLog {
        let mut log = EventLog::new(SessionId::new("s1"));
        let mut clock = Clock::new();
        clock.append(&mut log, preamble_event(SYSTEM_PROMPT_TEXT));
        clock.append(
            &mut log,
            user_event((0, 0), 0, UserOrigin::Human, "fix the failing test"),
        );
        clock.append(
            &mut log,
            assistant_event(
                (0, 0),
                vec![call_ref("read", 0, "read"), call_ref("bash", 1, "bash")],
                "on it",
            ),
        );
        clock.append(&mut log, dispatched_event("read", (0, 0), 0, "read"));
        clock.append(&mut log, dispatched_event("bash", (0, 0), 1, "bash"));

        let approval = |log: &mut EventLog, clock: &mut Clock| {
            clock.append(
                log,
                EventBody::Journal(JournalEvent::ApprovalRequested {
                    call: ToolCallId::new("bash"),
                    summary: "run cargo test".to_string(),
                    policy: "shell".to_string(),
                }),
            );
            clock.append(
                log,
                EventBody::Journal(JournalEvent::ApprovalDecided {
                    call: ToolCallId::new("bash"),
                    decision: ApprovalDecision::AllowOnce,
                }),
            );
        };

        if !approval_after_results {
            approval(&mut log, &mut clock);
        }
        for id in order {
            let (slot, text) = if id == "read" {
                (0, "fn foo() { ... }")
            } else {
                (1, "tests still failing")
            };
            clock.append(&mut log, tool_result_ok_event(id, (0, 0), slot, text));
        }
        if approval_after_results {
            approval(&mut log, &mut clock);
        }
        log
    }

    // `ContextNode::source()` is deliberately left out of this comparison. `Seq` is
    // assigned strictly by append order, so when `bash`'s and `read`'s results genuinely
    // trade places, their absolute `Seq` values necessarily trade too — there is no log
    // construction under which both orderings could land the same `Seq` on the same call
    // (that would require bash's `Seq` to be simultaneously less than and greater than
    // read's). What design.md 2.3 and the worked example's "byte-identical" phrasing
    // actually claim is order-independence of what reaches the model — exactly what
    // `ModelContext::model_view()` captures.
    let a = build(["bash", "read"], false);
    let b = build(["read", "bash"], false);
    let c = build(["read", "bash"], true);

    assert_eq!(project(&a).model_view(), project(&b).model_view());
    assert_eq!(project(&b).model_view(), project(&c).model_view());
}

#[test]
fn permutation_changes_provenance_but_not_the_view() {
    // The honesty guard for `projection_is_permutation_invariant`: without this test, an
    // over-stripped `model_view()` (say, reduced to a node count) would still make that
    // test pass. This test pins down that (a) the model view really is equal across the
    // two permutations, (b) the provenance (`sources()`) really does differ between them —
    // proving the two logs aren't secretly identical — and (c) full `ModelContext` equality
    // therefore fails, which is exactly why test 7 compares `model_view()` and not
    // `project(&a) == project(&b)`.
    fn build(order: [&str; 2]) -> EventLog {
        let mut log = EventLog::new(SessionId::new("s1"));
        let mut clock = Clock::new();
        clock.append(&mut log, preamble_event(SYSTEM_PROMPT_TEXT));
        clock.append(
            &mut log,
            user_event((0, 0), 0, UserOrigin::Human, "fix the failing test"),
        );
        clock.append(
            &mut log,
            assistant_event(
                (0, 0),
                vec![call_ref("read", 0, "read"), call_ref("bash", 1, "bash")],
                "on it",
            ),
        );
        clock.append(&mut log, dispatched_event("read", (0, 0), 0, "read"));
        clock.append(&mut log, dispatched_event("bash", (0, 0), 1, "bash"));
        for id in order {
            let (slot, text) = if id == "read" {
                (0, "fn foo() { ... }")
            } else {
                (1, "tests still failing")
            };
            clock.append(&mut log, tool_result_ok_event(id, (0, 0), slot, text));
        }
        log
    }

    let a = build(["bash", "read"]);
    let b = build(["read", "bash"]);

    // The model view is identical — the whole point of the theorem.
    assert_eq!(project(&a).model_view(), project(&b).model_view());

    // But provenance genuinely differs: the two results were assigned different `Seq`s
    // depending on append order. Sorting the raw `Seq` values would NOT show this — both
    // logs consume the same total event count, so they mint the exact same set of `Seq`
    // integers regardless of which result is appended first; sorting throws away exactly
    // the "which node got which `Seq`" fact this test exists to check. `nodes()` (and
    // hence `sources()`) is already in a canonical, deterministic order — sorted by
    // `SurfaceKey`, not by append order — so comparing the sequences as-is is the
    // apples-to-apples comparison: position `i` is "the source of the same model-visible
    // node" in both logs, and that's exactly where the two permutations disagree.
    let sources_a: Vec<Seq> = project(&a).sources().collect();
    let sources_b: Vec<Seq> = project(&b).sources().collect();
    assert_ne!(sources_a, sources_b);

    // And so full `ModelContext` equality (which includes `source`) fails, documenting why
    // test 7 must compare `model_view()` rather than `project(&a) == project(&b)`.
    assert_ne!(project(&a), project(&b));
}

#[test]
fn views_of_visibly_different_logs_differ() {
    // The other half of the honesty guard for `projection_is_permutation_invariant`.
    // `permutation_changes_provenance_but_not_the_view` pins that two logs with the SAME
    // visible content produce the SAME `model_view()`. But nothing so far pins the converse:
    // that two logs with genuinely DIFFERENT visible content produce DIFFERENT
    // `model_view()`s. A degenerate `model_view()` — say, reduced to a node count, or to
    // `()` — would sail through every `assert_eq!` in this file and still be wrong. This
    // test pins content-, count-, and shadow-sensitivity from that other side.

    // (1) Content sensitivity: two logs, identical in structure, differing in exactly one
    // `ContentBlock`'s text.
    fn build_with_text(text: &str) -> EventLog {
        let mut log = EventLog::new(SessionId::new("s1"));
        let mut clock = Clock::new();
        clock.append(&mut log, preamble_event(SYSTEM_PROMPT_TEXT));
        step_pair(&mut log, &mut clock, 0, text);
        log
    }
    let hello = project(&build_with_text("hello"));
    let goodbye = project(&build_with_text("goodbye"));
    assert_ne!(hello.model_view(), goodbye.model_view());

    // (2) Node-count sensitivity: one extra step_pair, nothing else different.
    fn build_with_steps(steps: u32) -> EventLog {
        let mut log = EventLog::new(SessionId::new("s1"));
        let mut clock = Clock::new();
        clock.append(&mut log, preamble_event(SYSTEM_PROMPT_TEXT));
        for step in 0..steps {
            step_pair(&mut log, &mut clock, step, "message");
        }
        log
    }
    let one_step = project(&build_with_steps(1));
    let two_steps = project(&build_with_steps(2));
    assert_ne!(one_step.model_view(), two_steps.model_view());

    // (3) Shadowed-status sensitivity: the same steps, with vs. without the compaction
    // shadow from `base_with_first_compaction` applied over them.
    fn build_unshadowed() -> EventLog {
        let mut log = EventLog::new(SessionId::new("s1"));
        let mut clock = Clock::new();
        clock.append(&mut log, preamble_event(SYSTEM_PROMPT_TEXT));
        for step in 0..4u32 {
            step_pair(&mut log, &mut clock, step, "message");
        }
        step_pair(&mut log, &mut clock, 4, "still going");
        log
    }
    let unshadowed = project(&build_unshadowed());
    let shadowed = project(&base_with_first_compaction());
    assert_ne!(unshadowed.model_view(), shadowed.model_view());
}

#[test]
fn steered_away_call_still_fills_its_slot() {
    let log = steered_away_log();
    let context = project(&log);

    assert_eq!(context.nodes().len(), 4);
    let keys: Vec<SurfaceKey> = context.nodes().iter().map(|n| n.key()).collect();
    assert_eq!(
        keys,
        vec![
            SurfaceKey::node(StepId::new(0, 0), Lane::Assistant, 0),
            SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0),
            SurfaceKey::node(StepId::new(0, 0), Lane::Results, 1),
            SurfaceKey::node(StepId::new(0, 1), Lane::Prelude, 0),
        ]
    );

    match context.nodes()[2].body() {
        NodeBody::ToolResult {
            call,
            content,
            is_error,
        } => {
            assert_eq!(call, &ToolCallId::new("bash"));
            assert!(*is_error);
            assert_eq!(
                content,
                &vec![ContentBlock::text("Skipped due to a queued user message.")]
            );
        }
        other => panic!("expected a ToolResult node at Results/1, got {other:?}"),
    }

    // The steer message's key (0,1)/Prelude/0 sorts after both (0,0)/Results/* keys, so
    // it appears after both results in `nodes()` — asserted above via the key ordering.
    match context.nodes()[3].body() {
        NodeBody::User { content } => {
            assert_eq!(
                content,
                &vec![ContentBlock::text("check the fixtures first")]
            );
        }
        other => panic!("expected a User node at (0,1)/Prelude/0, got {other:?}"),
    }
}

#[test]
fn every_assistant_call_has_a_visible_result() {
    let log = steered_away_log();
    let context = project(&log);

    let mut checked_any = false;
    for node in context.nodes() {
        if let NodeBody::Assistant { calls, .. } = node.body() {
            for call in calls {
                checked_any = true;
                let has_result = context.nodes().iter().any(
                    |n| matches!(n.body(), NodeBody::ToolResult { call: c, .. } if c == &call.id),
                );
                assert!(has_result, "no ToolResult found for call {:?}", call.id);
            }
        }
    }
    assert!(checked_any, "fixture had no AssistantMessage node to check");
}

#[test]
fn compaction_shadows_a_range() {
    let log = base_with_first_compaction();
    let context = project(&log);

    let in_range: Vec<&ContextNode> = context
        .nodes()
        .iter()
        .filter(|n| {
            n.key()
                .step()
                .is_some_and(|step| step >= StepId::new(0, 0) && step <= StepId::new(0, 3))
        })
        .collect();
    assert_eq!(in_range.len(), 1);
    assert!(in_range[0].shadowed());
    assert_eq!(
        in_range[0].key(),
        SurfaceKey::node(StepId::new(0, 0), Lane::Prelude, 0)
    );
    match in_range[0].body() {
        NodeBody::User { content } => {
            assert_eq!(content, &vec![ContentBlock::text("<pruned 4 steps: ...>")]);
        }
        other => panic!("expected a User node, got {other:?}"),
    }

    assert_eq!(
        context.system_prompt(),
        Some(&SystemPrompt(SYSTEM_PROMPT_TEXT.to_string()))
    );
    assert_eq!(context.replace_generation(), 1);

    let live: Vec<&ContextNode> = context
        .nodes()
        .iter()
        .filter(|n| n.key().step() == Some(StepId::new(0, 4)))
        .collect();
    assert_eq!(live.len(), 2, "the live tail at step (0,4) must survive");
}

#[test]
fn nested_compaction_shadows_the_earlier_summary() {
    let mut log = base_with_first_compaction();
    let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 5)).unwrap();
    log.append(
        Timestamp(1_000),
        EventBody::Surface(SurfaceEvent::Shadow(Shadow {
            op: ShadowOp::Replace { range },
            replacement: ShadowReplacement::User {
                content: vec![ContentBlock::text("<pruned 6 steps: ...>")],
            },
            cause: ShadowCause::Pruning { nodes_pruned: 12 },
        })),
    )
    .unwrap();

    let context = project(&log);
    let shadow_nodes: Vec<&ContextNode> = context.nodes().iter().filter(|n| n.shadowed()).collect();
    assert_eq!(shadow_nodes.len(), 1);
    match shadow_nodes[0].body() {
        NodeBody::User { content } => {
            assert_eq!(content, &vec![ContentBlock::text("<pruned 6 steps: ...>")]);
        }
        other => panic!("expected a User node, got {other:?}"),
    }
    // Two `Shadow` events were applied to this log (the base compaction plus this nested
    // one), even though only one summary node survives the second, wider replace —
    // `replace_generation` counts applied shadows, not surviving shadow nodes (I2).
    assert_eq!(context.replace_generation(), 2);
}

#[test]
fn oversized_output_is_superseded_in_place() {
    let mut log = EventLog::new(SessionId::new("s1"));
    let mut clock = Clock::new();
    clock.append(&mut log, preamble_event(SYSTEM_PROMPT_TEXT));
    clock.append(&mut log, dispatched_event("bash", (0, 0), 1, "bash"));
    let full_output = "x".repeat(50_000);
    // The call id of the result this eviction will supersede. Captured once so the
    // assertion below can compare against it directly, rather than a separately
    // hand-written literal that could drift from what was actually superseded.
    let superseded_call = ToolCallId::new("bash");
    clock.append(
        &mut log,
        tool_result_ok_event("bash", (0, 0), 1, &full_output),
    );

    let preview = "head ... tail (50000 bytes, stored at /var/log/bash-output.txt)";
    clock.append(
        &mut log,
        EventBody::Surface(SurfaceEvent::Shadow(Shadow {
            op: ShadowOp::Supersede {
                target: SurfaceKey::node(StepId::new(0, 0), Lane::Results, 1),
            },
            replacement: ShadowReplacement::ToolResult {
                content: vec![ContentBlock::text(preview)],
            },
            cause: ShadowCause::OversizedOutput {
                path: "/var/log/bash-output.txt".to_string(),
                bytes: 50_000,
                tokens: 12_500,
            },
        })),
    );

    let context = project(&log);
    let results: Vec<&ContextNode> = context
        .nodes()
        .iter()
        .filter(|n| n.key() == SurfaceKey::node(StepId::new(0, 0), Lane::Results, 1))
        .collect();
    assert_eq!(results.len(), 1);
    assert!(results[0].shadowed());
    match results[0].body() {
        NodeBody::ToolResult { call, content, .. } => {
            // `ShadowReplacement::ToolResult` carries no call id of its own (C1) — this
            // must be inherited from the SUPERSEDED RESULT, not the replacement.
            assert_eq!(call, &superseded_call);
            assert_eq!(content, &vec![ContentBlock::text(preview)]);
            assert_ne!(content, &vec![ContentBlock::text(full_output.clone())]);
        }
        other => panic!("expected a ToolResult node, got {other:?}"),
    }

    // The full output is still in the log, even though it's no longer visible.
    let full_output_still_present = log.events().iter().any(|event| {
        if let Some(SurfaceEvent::ToolResult(result)) = event.body.as_surface()
            && let ToolOutcome::Ok { content } = &result.outcome
        {
            return content == &vec![ContentBlock::text(full_output.clone())];
        }
        false
    });
    assert!(full_output_still_present);
}

#[test]
fn evicting_a_failed_result_stays_an_error() {
    // The outcome-preservation test (plan amendment 0885daa, Task 5 test 12b): evicting a
    // `Failed` result must still project as an error. Same shape as
    // `oversized_output_is_superseded_in_place`, but the superseded result is a failure —
    // e.g. a failed `cargo build`, the most common oversized output in a coding agent.
    let mut log = EventLog::new(SessionId::new("s1"));
    let mut clock = Clock::new();
    clock.append(&mut log, preamble_event(SYSTEM_PROMPT_TEXT));
    clock.append(&mut log, dispatched_event("bash", (0, 0), 1, "bash"));
    let full_output = "error[E0308]: mismatched types\n".repeat(20_000);
    clock.append(
        &mut log,
        EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
            call: ToolCallId::new("bash"),
            step: StepId::new(0, 0),
            slot: 1,
            outcome: ToolOutcome::Failed {
                class: ErrorClass::ToolFailure,
                message: full_output.clone(),
            },
        })),
    );

    let preview = "head ... tail (compiler errors, stored at /var/log/bash-output.txt)";
    clock.append(
        &mut log,
        EventBody::Surface(SurfaceEvent::Shadow(Shadow {
            op: ShadowOp::Supersede {
                target: SurfaceKey::node(StepId::new(0, 0), Lane::Results, 1),
            },
            replacement: ShadowReplacement::ToolResult {
                content: vec![ContentBlock::text(preview)],
            },
            cause: ShadowCause::OversizedOutput {
                path: "/var/log/bash-output.txt".to_string(),
                bytes: full_output.len() as u64,
                tokens: 12_500,
            },
        })),
    );

    let context = project(&log);
    let results: Vec<&ContextNode> = context
        .nodes()
        .iter()
        .filter(|n| n.key() == SurfaceKey::node(StepId::new(0, 0), Lane::Results, 1))
        .collect();
    assert_eq!(results.len(), 1);
    assert!(results[0].shadowed());
    match results[0].body() {
        NodeBody::ToolResult {
            call,
            content,
            is_error,
        } => {
            assert_eq!(call, &ToolCallId::new("bash"));
            assert_eq!(content, &vec![ContentBlock::text(preview)]);
            // The whole point of the test: eviction must inherit the underlying outcome's
            // error status, not hardcode `false`.
            assert!(
                *is_error,
                "evicting a Failed result must still project as an error"
            );
        }
        other => panic!("expected a ToolResult node, got {other:?}"),
    }

    // Positive control in the same test, so this proves inheritance rather than a flipped
    // constant: run the `Ok` case and assert `is_error == false`.
    let mut ok_log = EventLog::new(SessionId::new("s1"));
    let mut ok_clock = Clock::new();
    ok_clock.append(&mut ok_log, preamble_event(SYSTEM_PROMPT_TEXT));
    ok_clock.append(&mut ok_log, dispatched_event("bash", (0, 0), 1, "bash"));
    ok_clock.append(
        &mut ok_log,
        tool_result_ok_event("bash", (0, 0), 1, "build succeeded"),
    );
    ok_clock.append(
        &mut ok_log,
        EventBody::Surface(SurfaceEvent::Shadow(Shadow {
            op: ShadowOp::Supersede {
                target: SurfaceKey::node(StepId::new(0, 0), Lane::Results, 1),
            },
            replacement: ShadowReplacement::ToolResult {
                content: vec![ContentBlock::text(preview)],
            },
            cause: ShadowCause::OversizedOutput {
                path: "/var/log/bash-output.txt".to_string(),
                bytes: 100,
                tokens: 25,
            },
        })),
    );
    let ok_context = project(&ok_log);
    let ok_results: Vec<&ContextNode> = ok_context
        .nodes()
        .iter()
        .filter(|n| n.key() == SurfaceKey::node(StepId::new(0, 0), Lane::Results, 1))
        .collect();
    assert_eq!(ok_results.len(), 1);
    match ok_results[0].body() {
        NodeBody::ToolResult { is_error, .. } => {
            assert!(!*is_error, "evicting an Ok result must stay non-error");
        }
        other => panic!("expected a ToolResult node, got {other:?}"),
    }
}

#[test]
fn shadowing_never_touches_the_preamble() {
    let mut log = base_with_first_compaction();
    let mut clock = Clock::new();
    // Layer the oversized-output mechanism on top too (at the live step (0,4), outside
    // the already-compacted range), so this log exercises both shadow mechanisms at once.
    clock.append(&mut log, dispatched_event("bash", (0, 4), 1, "bash"));
    let full_output = "y".repeat(20_000);
    clock.append(
        &mut log,
        tool_result_ok_event("bash", (0, 4), 1, &full_output),
    );
    clock.append(
        &mut log,
        EventBody::Surface(SurfaceEvent::Shadow(Shadow {
            op: ShadowOp::Supersede {
                target: SurfaceKey::node(StepId::new(0, 4), Lane::Results, 1),
            },
            replacement: ShadowReplacement::ToolResult {
                content: vec![ContentBlock::text("preview")],
            },
            cause: ShadowCause::OversizedOutput {
                path: "/tmp/out".to_string(),
                bytes: 20_000,
                tokens: 5_000,
            },
        })),
    );

    let context = project(&log);
    assert_eq!(
        context.system_prompt(),
        Some(&SystemPrompt(SYSTEM_PROMPT_TEXT.to_string()))
    );
}
