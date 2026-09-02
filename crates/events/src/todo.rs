//! The todo tool's shared vocabulary: `TodoStatus`, `TodoItem`, the one rendering function,
//! the re-injection header, the liveness predicate, and the derivation of "the current list"
//! from the log (docs/design/todo.md).
//!
//! Everything here is inert with respect to the closed surface. `TodoStatus`/`TodoItem` are
//! plain data; `render_todo_list` is a pure function with exactly two callers in the workspace
//! — the tool's echo (todo.md §3.2) and the re-injection builder (todo.md §5.3) — and Global
//! Constraint 18 (docs/plans/todo-plan.md) says it must stay the only such function;
//! `latest_todo_list` is a read-only backward scan over `EventLog`, no cache, no index. Nothing
//! in this module appends anything to a log.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::content::ContentBlock;
use crate::journal::JournalEvent;
use crate::log::EventLog;

/// The four states a todo item can be in — the intersection of hermes, jcode and opencode's own
/// vocabularies, arrived at independently by all three (docs/design/todo.md §2.2). Closed by
/// ruling: an unrecognised wire string is a `ToolFailure`, never silently coerced.
///
/// jcode is the cautionary tale this enum exists to avoid: its own doc comment records that
/// "the todo tool historically accepted any string, so persisted sessions can contain natural
/// completion synonyms" (`done`, `finished`, `complete`), and its `canonical_todo_status`
/// compatibility shim now has to tolerate them **forever**, because the sessions are on disk.
/// This type never gets one — `from_wire` returns `Option`, never a `From<&str>` that would
/// coerce an unrecognised string into some default instead of refusing it.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    /// Not started yet.
    Pending,
    /// Actively being worked. By convention at most one item is `InProgress` at a time
    /// (docs/design/todo.md §2.6) — stated in the tool's `prompt_snippet`, never enforced here:
    /// this crate holds no policy.
    InProgress,
    /// Finished.
    Completed,
    /// Abandoned without finishing.
    Cancelled,
}

impl TodoStatus {
    /// The number of members in the closed set.
    pub const VARIANTS: usize = 4;

    /// The wire discriminant of every member, in declaration order.
    pub const NAMES: [&'static str; Self::VARIANTS] =
        ["pending", "in_progress", "completed", "cancelled"];

    /// The wire discriminant of this value. Exhaustive match, no `_` arm (Global Constraint 11,
    /// docs/plans/todo-plan.md).
    pub fn kind(&self) -> &'static str {
        match self {
            TodoStatus::Pending => "pending",
            TodoStatus::InProgress => "in_progress",
            TodoStatus::Completed => "completed",
            TodoStatus::Cancelled => "cancelled",
        }
    }

    /// The ASCII, one-byte-wide marker `render_todo_list` prints for this status
    /// (docs/design/todo.md §3.2: `[ ]`/`[~]`/`[x]`/`[-]`, chosen over opencode's Unicode
    /// symbols because a TUI cell has a width and a Unicode symbol's width is a question).
    /// Exhaustive match, no `_` arm.
    fn marker(&self) -> &'static str {
        match self {
            TodoStatus::Pending => "[ ]",
            TodoStatus::InProgress => "[~]",
            TodoStatus::Completed => "[x]",
            TodoStatus::Cancelled => "[-]",
        }
    }

    /// Parses a wire status string into a `TodoStatus`, or `None` if it is not one of the four
    /// legal values (docs/design/todo.md §2.2). `crates/tools/src/tools/todo.rs`'s parser
    /// (Task 2) uses this to turn an unrecognised status into a rejection message naming the
    /// offending value and all four legal ones.
    ///
    /// Deliberately NOT a `From<&str>`, and there is deliberately no synonym table anywhere
    /// near this function, ever. An infallible coercion needs either a default (silently wrong)
    /// or a growing table of tolerated synonyms — jcode's `canonical_todo_status`, this type's
    /// own doc comment names it by name as the shim this crate refuses to grow. Pre-1.0, a
    /// fifth status is a `SCHEMA_VERSION` bump, not a silent widening of what four strings
    /// already mean.
    pub fn from_wire(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(TodoStatus::Pending),
            "in_progress" => Some(TodoStatus::InProgress),
            "completed" => Some(TodoStatus::Completed),
            "cancelled" => Some(TodoStatus::Cancelled),
            _ => None,
        }
    }
}

/// One todo item, exactly as the tool accepted it (docs/design/todo.md §2.1, §4.2).
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct TodoItem {
    /// The item's text, trimmed. Never empty — an empty one is a `ToolFailure`, not a value.
    pub content: String,
    /// Its state. A closed set: spec §2.2 rules out the free string jcode is still paying for.
    pub status: TodoStatus,
}

/// The stable header a todo re-injection begins with (docs/design/todo.md §5.3). `pub` so a
/// compactor can recognise it and skip re-summarizing the block it introduces — hermes-agent's
/// `format_for_injection`/`ContextCompressor` mechanism, the one designed answer in the corpus
/// to compaction dropping a plan. Publishing the constant is what makes that possible for a
/// compactor this module does not own; this module does not require the skip.
pub const TODO_REINJECTION_HEADER: &str =
    "[hephaestus] current todo list, restated after compaction:";

/// Renders a todo list exactly as the model sees it — in the tool's own echo
/// (docs/design/todo.md §3.2) and in a post-compaction re-injection (§5.3). **The only place in
/// the workspace a todo list becomes text for the model** (Global Constraint 18,
/// docs/plans/todo-plan.md): the tool's `execute` and the re-injection builder both call this
/// and nothing else builds one, which is what makes "the model sees the same bytes twice"
/// (todo.md §5) a checkable claim rather than a hopeful one.
///
/// Deterministic, byte for byte, for a given list: same input, same output, always. `content`
/// is rendered verbatim — this function trims nothing, rewrites nothing, sorts nothing, and
/// never touches a caller's text beyond interpolating it into the line it owns.
///
/// An empty slice renders as the one-line cleared form; otherwise a header line naming the
/// total and the nonzero per-status counts (completed, in progress, pending, cancelled — the
/// order todo.md §3.2's own worked example uses for the first three, extended here for the
/// fourth status that example never exercises), followed by one `[marker] N. content` line per
/// item, 1-based.
pub fn render_todo_list(todos: &[TodoItem]) -> String {
    if todos.is_empty() {
        return "todo list cleared — 0 items".to_string();
    }

    let mut completed = 0usize;
    let mut in_progress = 0usize;
    let mut pending = 0usize;
    let mut cancelled = 0usize;
    for item in todos {
        match &item.status {
            TodoStatus::Completed => completed += 1,
            TodoStatus::InProgress => in_progress += 1,
            TodoStatus::Pending => pending += 1,
            TodoStatus::Cancelled => cancelled += 1,
        }
    }

    let mut counts = Vec::with_capacity(4);
    if completed > 0 {
        counts.push(format!("{completed} completed"));
    }
    if in_progress > 0 {
        counts.push(format!("{in_progress} in progress"));
    }
    if pending > 0 {
        counts.push(format!("{pending} pending"));
    }
    if cancelled > 0 {
        counts.push(format!("{cancelled} cancelled"));
    }

    let mut out = format!(
        "todo list accepted — {} items ({})",
        todos.len(),
        counts.join(", ")
    );
    for (index, item) in todos.iter().enumerate() {
        out.push('\n');
        out.push_str(item.status.marker());
        out.push(' ');
        out.push_str(&(index + 1).to_string());
        out.push_str(". ");
        out.push_str(&item.content);
    }
    out
}

/// `false` for an empty list and for a list where every item is `Completed` or `Cancelled` —
/// there is no outstanding work to remember (docs/design/todo.md §5.3's skip table). Global
/// Constraint 19's Rust half (docs/plans/todo-plan.md): the panel's hide predicate and the
/// re-injection's skip predicate are one function, so this is also what
/// `web/src/ui/TodoPanel.tsx` (Task 7) must reproduce byte-for-byte as a TypeScript twin,
/// sharing this function's test-case table.
pub fn todo_list_is_live(todos: &[TodoItem]) -> bool {
    todos
        .iter()
        .any(|item| !matches!(item.status, TodoStatus::Completed | TodoStatus::Cancelled))
}

/// The current todo list, derived from the log rather than cached anywhere
/// (docs/design/todo.md §4.5: "no cached copy, no field on any struct, and no store") — a
/// backward scan of `log.events()` for the newest `JournalEvent::TodoUpdated`. A rejected
/// `todo` call appends no mirror (§4.3 item 2), so this returns the newest *accepted* list
/// without re-running validation.
///
/// No index, no cache: the scan runs once per re-injection, rarer even than
/// `handle_turn_diff`'s own per-user-action backward scan for the newest `WorkspaceSnapshotted`
/// this function is modeled on (diffs-plan.md Task 9).
pub fn latest_todo_list(log: &EventLog) -> Option<&Vec<TodoItem>> {
    for event in log.events().iter().rev() {
        if let Some(JournalEvent::TodoUpdated { todos, .. }) = event.body.as_journal() {
            return Some(todos);
        }
    }
    None
}

/// The one `UserMessage` a compaction appends so the model does not lose its own plan
/// (docs/design/todo.md §5). `None` when there is nothing live to restate — no list, an empty
/// list, or every item done or cancelled (§5.3's table, which is `todo_list_is_live`).
///
/// This function does NOT append. `ServerCompactionHooks::after` (crates/server) owns *when*
/// and owns the `UserMessage` it builds around this; this owns *what* (docs/design/todo.md
/// §5.4). No `UserOrigin` is chosen here — the caller builds the `UserMessage` and must use
/// `UserOrigin::Synthetic` (todo.md §5.2).
///
/// Body: `latest_todo_list(log)`, filtered through `todo_list_is_live`, rendered as
/// `TODO_REINJECTION_HEADER` + `"\n"` + `render_todo_list(..)` — the exact same bytes the
/// tool's own echo produced (Global Constraint 18, docs/plans/todo-plan.md: `render_todo_list`
/// is the only place a todo list becomes text for the model) — wrapped in exactly one
/// `ContentBlock::Text`.
pub fn todo_reinjection(log: &EventLog) -> Option<Vec<ContentBlock>> {
    let todos = latest_todo_list(log)?;
    if !todo_list_is_live(todos) {
        return None;
    }
    let text = format!("{TODO_REINJECTION_HEADER}\n{}", render_todo_list(todos));
    Some(vec![ContentBlock::Text { text }])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::{ContentBlock, ErrorClass, SystemPrompt};
    use crate::event::EventBody;
    use crate::ids::{SessionId, StepId, Timestamp, ToolCallId};
    use crate::surface::{Preamble, SurfaceEvent, ToolOutcome, ToolResult};

    // ---- TodoStatus census (docs/plans/todo-plan.md Task 1: "TodoStatus's own census") ----

    #[test]
    fn todo_status_census_matches_the_enum() {
        let variants = [
            TodoStatus::Pending,
            TodoStatus::InProgress,
            TodoStatus::Completed,
            TodoStatus::Cancelled,
        ];
        assert_eq!(variants.len(), TodoStatus::VARIANTS);
        assert_eq!(TodoStatus::NAMES.len(), TodoStatus::VARIANTS);
        let kinds: Vec<&'static str> = variants.iter().map(TodoStatus::kind).collect();
        assert_eq!(kinds, TodoStatus::NAMES);
    }

    #[test]
    fn from_wire_round_trips_every_legal_name() {
        for name in TodoStatus::NAMES {
            let parsed =
                TodoStatus::from_wire(name).unwrap_or_else(|| panic!("{name} should parse"));
            assert_eq!(parsed.kind(), name);
        }
    }

    #[test]
    fn from_wire_rejects_unknown_values_and_jcodes_own_synonyms() {
        // jcode's own synonyms — exactly what this closed enum refuses to accept, ever
        // (docs/design/todo.md §2.2, `from_wire`'s own doc comment).
        for bad in ["done", "finished", "complete", "", "PENDING", "in-progress"] {
            assert_eq!(TodoStatus::from_wire(bad), None, "{bad:?} must not parse");
        }
    }

    // ---- render_todo_list ----

    #[test]
    fn render_todo_list_pins_the_spec_example_byte_for_byte() {
        // docs/design/todo.md §3.2's own worked example.
        let todos = vec![
            TodoItem {
                content: "read the diffs spec".to_string(),
                status: TodoStatus::Completed,
            },
            TodoItem {
                content: "write the todo spec".to_string(),
                status: TodoStatus::InProgress,
            },
            TodoItem {
                content: "run the tests".to_string(),
                status: TodoStatus::Pending,
            },
        ];
        let expected = "todo list accepted — 3 items (1 completed, 1 in progress, 1 pending)\n\
                         [x] 1. read the diffs spec\n\
                         [~] 2. write the todo spec\n\
                         [ ] 3. run the tests";
        assert_eq!(render_todo_list(&todos), expected);
    }

    #[test]
    fn render_todo_list_empty_slice_is_the_cleared_form() {
        // docs/design/todo.md §3.2: "An empty list ... renders as one line".
        assert_eq!(render_todo_list(&[]), "todo list cleared — 0 items");
    }

    #[test]
    fn render_todo_list_one_item_per_status() {
        let todos = vec![
            TodoItem {
                content: "a pending item".to_string(),
                status: TodoStatus::Pending,
            },
            TodoItem {
                content: "an in-progress item".to_string(),
                status: TodoStatus::InProgress,
            },
            TodoItem {
                content: "a completed item".to_string(),
                status: TodoStatus::Completed,
            },
            TodoItem {
                content: "a cancelled item".to_string(),
                status: TodoStatus::Cancelled,
            },
        ];
        let expected = "todo list accepted — 4 items (1 completed, 1 in progress, 1 pending, 1 cancelled)\n\
             [ ] 1. a pending item\n\
             [~] 2. an in-progress item\n\
             [x] 3. a completed item\n\
             [-] 4. a cancelled item";
        assert_eq!(render_todo_list(&todos), expected);
    }

    #[test]
    fn render_todo_list_at_max_todo_items() {
        // PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up
        // (docs/design/todo.md §2.5). `MAX_TODO_ITEMS` itself lands in
        // `crates/tools/src/tools/todo.rs` (todo-plan.md Task 2), so this test uses the number
        // directly, with this comment naming its source, since the constant does not exist in
        // this crate.
        const MAX_TODO_ITEMS: usize = 40;
        let todos: Vec<TodoItem> = (1..=MAX_TODO_ITEMS)
            .map(|n| TodoItem {
                content: format!("item {n}"),
                status: TodoStatus::Pending,
            })
            .collect();

        // Built independently of `render_todo_list`'s own loop, straight from todo.md §3.2's
        // format, so this is a real pin rather than the function checking itself.
        let mut expected =
            format!("todo list accepted — {MAX_TODO_ITEMS} items ({MAX_TODO_ITEMS} pending)");
        for n in 1..=MAX_TODO_ITEMS {
            expected.push('\n');
            expected.push_str(&format!("[ ] {n}. item {n}"));
        }

        assert_eq!(render_todo_list(&todos), expected);
    }

    #[test]
    fn render_todo_list_renders_content_verbatim() {
        // A newline and a non-ASCII character inside `content` — the renderer never rewrites
        // content, only interpolates it (docs/design/todo.md §3.2, this function's own doc).
        let todos = vec![TodoItem {
            content: "first line\nsecond line — café ☕".to_string(),
            status: TodoStatus::Pending,
        }];
        assert_eq!(
            render_todo_list(&todos),
            "todo list accepted — 1 items (1 pending)\n[ ] 1. first line\nsecond line — café ☕"
        );
    }

    // ---- todo_list_is_live ----

    #[test]
    fn todo_list_is_live_cases() {
        let pending = |c: &str| TodoItem {
            content: c.to_string(),
            status: TodoStatus::Pending,
        };
        let completed = |c: &str| TodoItem {
            content: c.to_string(),
            status: TodoStatus::Completed,
        };
        let cancelled = |c: &str| TodoItem {
            content: c.to_string(),
            status: TodoStatus::Cancelled,
        };

        assert!(!todo_list_is_live(&[]), "empty list is not live");
        assert!(
            !todo_list_is_live(&[completed("a"), completed("b")]),
            "all-completed is not live"
        );
        assert!(
            !todo_list_is_live(&[cancelled("a"), cancelled("b")]),
            "all-cancelled is not live"
        );
        assert!(
            !todo_list_is_live(&[completed("a"), cancelled("b")]),
            "a mix of completed and cancelled is not live"
        );
        assert!(
            todo_list_is_live(&[completed("a"), pending("b")]),
            "one pending among completed ones is live"
        );
    }

    // ---- latest_todo_list ----

    fn preamble_event() -> EventBody {
        EventBody::Surface(SurfaceEvent::Preamble(Preamble {
            system_prompt: SystemPrompt("test".to_string()),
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

    fn result_failed_event(call: &str, step: u32, slot: u16) -> EventBody {
        EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
            call: ToolCallId::new(call),
            step: StepId::new(0, step),
            slot,
            outcome: ToolOutcome::Failed {
                class: ErrorClass::ToolFailure,
                message: "unknown status \"done\"".to_string(),
            },
        }))
    }

    fn mirror_event(call: &str, todos: Vec<TodoItem>) -> EventBody {
        EventBody::Journal(JournalEvent::TodoUpdated {
            call: ToolCallId::new(call),
            todos,
        })
    }

    /// Dispatch + accepted result + mirror, at a fresh step so slot bookkeeping never collides.
    fn accepted_call(log: &mut EventLog, t: &mut u64, call: &str, step: u32, todos: Vec<TodoItem>) {
        log.append(Timestamp(*t), dispatched_event(call, step, 0))
            .unwrap();
        *t += 1;
        log.append(Timestamp(*t), result_ok_event(call, step, 0))
            .unwrap();
        *t += 1;
        log.append(Timestamp(*t), mirror_event(call, todos))
            .unwrap();
        *t += 1;
    }

    /// Dispatch + failed result, no mirror — todo.md §4.3 item 2's invariant.
    fn rejected_call(log: &mut EventLog, t: &mut u64, call: &str, step: u32) {
        log.append(Timestamp(*t), dispatched_event(call, step, 0))
            .unwrap();
        *t += 1;
        log.append(Timestamp(*t), result_failed_event(call, step, 0))
            .unwrap();
        *t += 1;
    }

    #[test]
    fn latest_todo_list_none_over_a_log_with_zero_mirrors() {
        let mut log = EventLog::new(SessionId::new("s1"));
        log.append(Timestamp(0), preamble_event()).unwrap();
        assert_eq!(latest_todo_list(&log), None);
    }

    #[test]
    fn latest_todo_list_returns_the_one_mirror() {
        let mut log = EventLog::new(SessionId::new("s1"));
        let mut t = 0u64;
        log.append(Timestamp(t), preamble_event()).unwrap();
        t += 1;
        let todos = vec![TodoItem {
            content: "a".to_string(),
            status: TodoStatus::Pending,
        }];
        accepted_call(&mut log, &mut t, "c1", 0, todos.clone());
        assert_eq!(latest_todo_list(&log), Some(&todos));
    }

    #[test]
    fn latest_todo_list_returns_the_newest_of_three_by_seq() {
        let mut log = EventLog::new(SessionId::new("s1"));
        let mut t = 0u64;
        log.append(Timestamp(t), preamble_event()).unwrap();
        t += 1;
        let first = vec![TodoItem {
            content: "first".to_string(),
            status: TodoStatus::Pending,
        }];
        let second = vec![TodoItem {
            content: "second".to_string(),
            status: TodoStatus::Pending,
        }];
        let third = vec![TodoItem {
            content: "third".to_string(),
            status: TodoStatus::Pending,
        }];
        accepted_call(&mut log, &mut t, "c1", 0, first);
        accepted_call(&mut log, &mut t, "c2", 1, second);
        accepted_call(&mut log, &mut t, "c3", 2, third.clone());
        assert_eq!(latest_todo_list(&log), Some(&third));
    }

    #[test]
    fn latest_todo_list_survives_a_rejected_newest_call() {
        // todo.md §4.3 item 2, the important one: a rejected call appends no mirror, so the
        // newest ACCEPTED list is still the answer even when a later call failed validation.
        let mut log = EventLog::new(SessionId::new("s1"));
        let mut t = 0u64;
        log.append(Timestamp(t), preamble_event()).unwrap();
        t += 1;
        let accepted = vec![TodoItem {
            content: "kept".to_string(),
            status: TodoStatus::Pending,
        }];
        accepted_call(&mut log, &mut t, "c1", 0, accepted.clone());
        rejected_call(&mut log, &mut t, "c2", 1);
        assert_eq!(
            latest_todo_list(&log),
            Some(&accepted),
            "a rejected newest call must not hide the older accepted list"
        );
    }
}
