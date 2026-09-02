//! Integration tests for `todo_reinjection` (docs/design/todo.md §5, docs/plans/todo-plan.md
//! Task 5), in the worked-examples style `crates/events/tests/worked_examples.rs` already uses:
//! every log here is built purely through `EventLog::append`, and the accumulation test asserts
//! against `project()` — never at a private field.
//!
//! §5.3's skip table has three named rows, but the middle one ("every item is `Completed` or
//! `Cancelled`") covers more than one shape; this file's four skip tests enumerate the four
//! orthogonal "nothing to say" cases the plan names: never called, cleared on purpose,
//! all-completed, all-cancelled — the same four `todo_list_is_live_cases`
//! (`crates/events/src/todo.rs`) exercises at the predicate level, exercised here at the
//! `todo_reinjection` level instead.

use hephaestus_events::*;

/// Mints increasing `Timestamp`s, exactly as `worked_examples.rs`'s own `Clock` does.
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

fn preamble_event() -> EventBody {
    EventBody::Surface(SurfaceEvent::Preamble(Preamble {
        system_prompt: SystemPrompt("you are a careful coding agent".to_string()),
        tools: vec![],
    }))
}

fn dispatched_event(call: &str, step: u32, slot: u16) -> EventBody {
    EventBody::Journal(JournalEvent::ToolCallDispatched {
        call: ToolCallId::new(call),
        step: StepId::new(0, step),
        slot,
        name: "todo".to_string(),
        args: serde_json::json!({}),
    })
}

fn result_ok_event(call: &str, step: u32, slot: u16) -> EventBody {
    EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
        call: ToolCallId::new(call),
        step: StepId::new(0, step),
        slot,
        outcome: ToolOutcome::Ok {
            content: vec![ContentBlock::text("ok")],
        },
    }))
}

fn mirror_event(call: &str, todos: Vec<TodoItem>) -> EventBody {
    EventBody::Journal(JournalEvent::TodoUpdated {
        call: ToolCallId::new(call),
        todos,
    })
}

/// Dispatch + accepted result + mirror, at `step`/`slot` — the same shape
/// `crates/events/src/todo.rs`'s own `accepted_call` test helper uses, so a `todo` call in
/// this file's logs looks exactly like one `crates/tools`/`crates/core` would produce.
fn accepted_call(
    log: &mut EventLog,
    clock: &mut Clock,
    call: &str,
    step: u32,
    todos: Vec<TodoItem>,
) {
    clock.append(log, dispatched_event(call, step, 0));
    clock.append(log, result_ok_event(call, step, 0));
    clock.append(log, mirror_event(call, todos));
}

fn synthetic_reinjection_event(step: u32, slot: u16, content: Vec<ContentBlock>) -> EventBody {
    EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
        step: StepId::new(0, step),
        slot,
        origin: UserOrigin::Synthetic,
        content,
    }))
}

fn replace_shadow_event(from: u32, to: u32) -> EventBody {
    let range = SurfaceRange::new(StepId::new(0, from), StepId::new(0, to)).unwrap();
    EventBody::Surface(SurfaceEvent::Shadow(Shadow {
        op: ShadowOp::Replace { range },
        replacement: ShadowReplacement::User {
            content: vec![ContentBlock::text("<pruned>")],
        },
        cause: ShadowCause::Pruning { nodes_pruned: 1 },
    }))
}

fn pending(content: &str) -> TodoItem {
    TodoItem {
        content: content.to_string(),
        status: TodoStatus::Pending,
    }
}

fn completed(content: &str) -> TodoItem {
    TodoItem {
        content: content.to_string(),
        status: TodoStatus::Completed,
    }
}

fn cancelled(content: &str) -> TodoItem {
    TodoItem {
        content: content.to_string(),
        status: TodoStatus::Cancelled,
    }
}

// ---- §5.3's skip table, four orthogonal "nothing to say" cases ----

#[test]
fn none_when_the_tool_was_never_called() {
    let mut log = EventLog::new(SessionId::new("s1"));
    let mut clock = Clock::new();
    clock.append(&mut log, preamble_event());

    assert_eq!(
        todo_reinjection(&log),
        None,
        "a session that never used the tool must pay zero tokens for it (todo.md §5.3 row 1)"
    );
}

#[test]
fn none_when_the_newest_list_is_empty() {
    let mut log = EventLog::new(SessionId::new("s1"));
    let mut clock = Clock::new();
    clock.append(&mut log, preamble_event());
    accepted_call(&mut log, &mut clock, "c1", 0, vec![]);

    assert_eq!(
        todo_reinjection(&log),
        None,
        "the model cleared its plan on purpose; restating \"0 items\" would be noise \
         (todo.md §5.3 row 2)"
    );
}

#[test]
fn none_when_every_item_is_completed() {
    let mut log = EventLog::new(SessionId::new("s1"));
    let mut clock = Clock::new();
    clock.append(&mut log, preamble_event());
    accepted_call(
        &mut log,
        &mut clock,
        "c1",
        0,
        vec![completed("a"), completed("b")],
    );

    assert_eq!(
        todo_reinjection(&log),
        None,
        "no outstanding work to remember (todo.md §5.3 row 3)"
    );
}

#[test]
fn none_when_every_item_is_cancelled() {
    let mut log = EventLog::new(SessionId::new("s1"));
    let mut clock = Clock::new();
    clock.append(&mut log, preamble_event());
    accepted_call(
        &mut log,
        &mut clock,
        "c1",
        0,
        vec![cancelled("a"), cancelled("b")],
    );

    assert_eq!(
        todo_reinjection(&log),
        None,
        "no outstanding work to remember (todo.md §5.3 row 3)"
    );
}

// ---- a live list ----

#[test]
fn a_live_list_returns_exactly_one_content_block_text() {
    let mut log = EventLog::new(SessionId::new("s1"));
    let mut clock = Clock::new();
    clock.append(&mut log, preamble_event());
    let todos = vec![completed("a"), pending("b")];
    accepted_call(&mut log, &mut clock, "c1", 0, todos);

    let blocks = todo_reinjection(&log).expect("one pending item among completed ones is live");
    assert_eq!(blocks.len(), 1, "exactly one ContentBlock (todo.md §5.3)");
    assert!(
        matches!(blocks[0], ContentBlock::Text { .. }),
        "the one block must be Text, got {:?}",
        blocks[0]
    );
}

#[test]
fn the_text_starts_with_the_header_and_the_remainder_is_byte_identical_to_render_todo_list() {
    let mut log = EventLog::new(SessionId::new("s1"));
    let mut clock = Clock::new();
    clock.append(&mut log, preamble_event());
    let todos = vec![
        completed("read the diffs spec"),
        TodoItem {
            content: "write the todo spec".to_string(),
            status: TodoStatus::InProgress,
        },
        pending("run the tests"),
    ];
    accepted_call(&mut log, &mut clock, "c1", 0, todos.clone());

    let blocks = todo_reinjection(&log).unwrap();
    let ContentBlock::Text { text } = &blocks[0] else {
        panic!("expected Text, got {:?}", blocks[0]);
    };
    assert!(
        text.starts_with(TODO_REINJECTION_HEADER),
        "must begin with the stable header a compactor can match on (todo.md §5.3): {text:?}"
    );
    let remainder = &text[TODO_REINJECTION_HEADER.len()..];
    let expected_remainder = format!("\n{}", render_todo_list(&todos));
    assert_eq!(
        remainder, expected_remainder,
        "the model must see the exact same bytes the tool's own echo produced \
         (Global Constraint 18, docs/plans/todo-plan.md)"
    );
}

// ---- the newest mirror survives a Shadow, because Shadow never touches a journal event ----

#[test]
fn a_shadow_after_the_newest_mirror_does_not_hide_it() {
    let mut log = EventLog::new(SessionId::new("s1"));
    let mut clock = Clock::new();
    clock.append(&mut log, preamble_event());
    let todos = vec![pending("still open")];
    accepted_call(&mut log, &mut clock, "c1", 0, todos.clone());
    clock.append(&mut log, replace_shadow_event(0, 0));

    let blocks = todo_reinjection(&log)
        .expect("the mirror is a JournalEvent; Shadow reaches surface events only (todo.md §4.1)");
    let ContentBlock::Text { text } = &blocks[0] else {
        panic!("expected Text");
    };
    assert_eq!(
        text,
        &format!("{TODO_REINJECTION_HEADER}\n{}", render_todo_list(&todos))
    );
}

// ---- todo.md §5.5 / compaction.md §8.1's theorem: copies do not accumulate ----

/// Hand-builds a log with two compaction passes, each appending a `Synthetic` re-injection
/// after its own `Shadow::Replace`, and proves — against the real `project()`, not the raw log
/// — that only the newer re-injection survives.
///
/// Layout (mirroring compaction.md §8.1's own theorem: "every re-injection is the first step
/// of the next pass's head range"):
/// - step 0: `todo` call, mirror A
/// - `Shadow::Replace` over step 0..=0 (pass 1's range)
/// - step 1: re-injection A (`Synthetic` `UserMessage`, landing right after pass 1's range —
///   `range.last_step() + 1`, unshadowed when it lands)
/// - step 1 (same step — a second lane): `todo` call, mirror B
/// - `Shadow::Replace` over step 1..=1 (pass 2's range, whose head is exactly step 1 — the
///   step re-injection A occupies, so pass 2's own shadow swallows it "by construction")
/// - step 2: re-injection B, landing after pass 2's range — unshadowed
#[test]
fn copies_do_not_accumulate_exactly_one_reinjection_survives_and_it_is_the_newer_one() {
    let mut log = EventLog::new(SessionId::new("s1"));
    let mut clock = Clock::new();
    clock.append(&mut log, preamble_event());

    // Mirror A, and the re-injection built from it.
    let list_a = vec![pending("item A")];
    accepted_call(&mut log, &mut clock, "ta", 0, list_a);
    let content_a = todo_reinjection(&log).expect("list A is live");

    // Pass 1's Shadow::Replace covers step 0 — mirror A's step — and re-injection A lands
    // right after it, at step 1, strictly outside that range (compaction.md §8.1's `at`
    // contract).
    clock.append(&mut log, replace_shadow_event(0, 0));
    clock.append(
        &mut log,
        synthetic_reinjection_event(1, 0, content_a.clone()),
    );

    // Mirror B, also at step 1 (a different lane — Results, not Prelude), and the
    // re-injection built from it.
    clock.append(&mut log, dispatched_event("tb", 1, 0));
    clock.append(&mut log, result_ok_event("tb", 1, 0));
    let list_b = vec![pending("item B")];
    clock.append(&mut log, mirror_event("tb", list_b));
    let content_b = todo_reinjection(&log).expect("list B is live, and is the newest mirror");
    assert_ne!(
        content_a, content_b,
        "the fixture must be able to tell the two re-injections apart"
    );

    // Pass 2's Shadow::Replace covers step 1 — exactly the step re-injection A occupies, the
    // "first step of the next pass's head range" compaction.md §8.1's theorem names — so it
    // swallows re-injection A along with mirror B's tool call. Re-injection B lands after it,
    // at step 2, unshadowed.
    clock.append(&mut log, replace_shadow_event(1, 1));
    clock.append(
        &mut log,
        synthetic_reinjection_event(2, 0, content_b.clone()),
    );

    let context = project(&log);
    let survivors: Vec<&Vec<ContentBlock>> = context
        .nodes()
        .iter()
        .filter_map(|node| match node.body() {
            NodeBody::User { content } => {
                let is_reinjection = content.iter().any(|block| {
                    matches!(block, ContentBlock::Text { text } if text.starts_with(TODO_REINJECTION_HEADER))
                });
                is_reinjection.then_some(content)
            }
            _ => None,
        })
        .collect();

    assert_eq!(
        survivors.len(),
        1,
        "todo.md §5.5 / compaction.md §8.1's theorem: pass n+1's head begins exactly at \
         re-injection n's step, so it is swallowed by construction — the projection must \
         carry at most one live re-injection. Got {}: {survivors:?}",
        survivors.len()
    );
    assert_eq!(
        survivors[0], &content_b,
        "the ONE surviving re-injection must be the newer one (B's), not the older one (A's) \
         — todo.md §5.5"
    );
}
