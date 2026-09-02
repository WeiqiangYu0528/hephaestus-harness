//! `todo` (docs/design/todo.md): write-whole-list, no read call, no merge-by-id (§1.2).
//! Registered in [`crate::catalog`] as of todo-plan.md Task 3, appended last
//! (docs/design/todo.md §1.4 — position "last", never "seventh").
//!
//! The parser below implements every row of todo.md §2.3's table: trim ASCII whitespace, reject
//! empty-after-trim content, preserve submitted order, allow duplicates, parse `status` through
//! [`TodoStatus::from_wire`] or reject naming the offending value and all four legal ones, and
//! enforce the two caps below. `execute` never builds the rendered body itself — Global
//! Constraint 18 (todo-plan.md) reserves that to `hephaestus_events::render_todo_list`, the one
//! function both the echo (§3.2) and the post-compaction re-injection (§5.3) call.
//!
//! `journal_mirror` (todo-plan.md Task 3, docs/design/todo.md §4.4) re-parses `args` through
//! the SAME private `parse_todos` `execute` used, so the mirror and the echo can never describe
//! different lists — re-parsing rather than threading the accepted list through `ToolOutput` is
//! deliberate, since widening `ToolOutput::body` for one tool would change what a tool's output
//! *is*.

use hephaestus_events::{JournalEvent, TodoItem, TodoStatus, ToolCallId, render_todo_list};

use crate::schema;
use crate::tool::{ResultView, Tool, ToolContext, ToolFailure, ToolOutput};

/// `todo` (docs/design/todo.md §1.4): a zero-field unit struct, like the other six
/// (`crates/tools/src/catalog.rs`: "every tool struct here is a zero-field unit type").
/// Constructed by `catalog()` as of todo-plan.md Task 3.
pub struct Todo;

// ---- Provenance (Global Constraint 10, todo-plan.md) --------------------------------------
//
// Every `const` below carries a comment containing the literal string `PROVENANCE:`, copied
// verbatim from docs/design/todo.md §2.5. `every_constant_has_a_provenance_comment` (this
// file's own test module) reads this file's own source via `include_str!` and fails the build
// if a constant is ever added here without one — ported from `crates/core/src/config.rs`'s
// mechanism (as `crates/vcs/src/config.rs` did), scoped to this module because `tools` has no
// crate-wide `config.rs` yet.

/// Cap on the number of items one `todo` call may submit (docs/design/todo.md §2.5).
///
/// PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up. hermes bounds
/// this and does not publish a number. Replacement: the item-count distribution from §0.1's own
/// N-task run, which produces it as a by-product.
pub const MAX_TODO_ITEMS: usize = 40;

/// Cap on one item's `content`, in bytes after trimming (docs/design/todo.md §2.5).
///
/// PROVENANCE: NONE — invented, flagged. A todo item is a line, not a paragraph; 500 bytes is
/// past any line a human reads. Same replacement.
pub const MAX_TODO_CONTENT_BYTES: usize = 500;

/// Cap on the rendered result body (docs/design/todo.md §2.5).
///
/// PROVENANCE: derived, not invented: it must sit far below `core`'s eviction threshold so a
/// todo result is never the thing that trips the design.md 3.4 eviction sequence — a shadowed,
/// head/tail-previewed todo list would be a plan the model can no longer read, which is the one
/// failure mode this tool exists to prevent. `core::config::EVICTION_THRESHOLD_BYTES` is 50,000
/// bytes, cited here **by value, not by import** (`tools` cannot depend on `core` — the crate
/// graph runs the other way, `crates/tools/src/lib.rs`'s own doc). The two caps above already
/// bound the render to well under this; it is the belt.
///
/// `#[allow(dead_code)]`: not read anywhere yet — it documents the safety margin rather than
/// being enforced by this tool itself (the two caps above already bound the render well under
/// it). Kept `pub` so a future caller (e.g. a test asserting the margin, or `core`) can read it
/// without duplicating the number.
#[allow(dead_code)]
pub const MAX_TODO_RESULT_BYTES: usize = 32 * 1024;

impl Tool for Todo {
    fn name(&self) -> &'static str {
        "todo"
    }

    fn description(&self) -> &'static str {
        "Write the whole todo list, replacing any previous one. Not a merge: every call must \
         include every item still relevant, in the order they should be read. An empty list \
         clears the plan."
    }

    fn input_schema(&self) -> serde_json::Value {
        schema::object(
            &[(
                "todos",
                schema::array(
                    "The complete todo list, written in full — not a delta. Order is the \
                     reading order and is preserved verbatim; duplicates are allowed.",
                    schema::object(
                        &[
                            ("content", schema::string("The item's text.")),
                            (
                                "status",
                                schema::string_enum("The item's state.", &TodoStatus::NAMES),
                            ),
                        ],
                        &["content", "status"],
                    ),
                ),
            )],
            &["todos"],
        )
    }

    fn prompt_snippet(&self) -> &'static str {
        "todo: Write the whole todo list, replacing any previous one — this is not a merge, so \
         every call must include every item still relevant, in the order they should be read. \
         Each item has content and a status: pending, in_progress, completed, or cancelled. By \
         convention, keep at most one item in_progress at a time — this is a convention this \
         tool does not enforce, not a rule it checks. Call with an empty todos array to clear \
         the plan once everything is done."
    }

    fn execute(
        &self,
        _ctx: &ToolContext<'_>,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolFailure> {
        let accepted = parse_todos(&args)?;
        Ok(ToolOutput {
            body: render_todo_list(&accepted),
            eviction_hint: None,
        })
    }

    fn render_call(&self, args: &serde_json::Value) -> String {
        let todos = args.get("todos").and_then(|v| v.as_array());
        match todos {
            Some(todos) => {
                let done = todos
                    .iter()
                    .filter(|item| item.get("status").and_then(|v| v.as_str()) == Some("completed"))
                    .count();
                format!("todo: {} items, {done} done", todos.len())
            }
            None => "todo: <invalid args>".to_string(),
        }
    }

    fn render_result(&self, _args: &serde_json::Value, result: ResultView<'_>) -> String {
        match result {
            ResultView::Ok { body } => first_line(body).unwrap_or_default(),
            ResultView::Failed { message, .. } => message.to_string(),
            ResultView::Synthetic { message, .. } => message.to_string(),
            ResultView::Evicted { body, .. } => first_line(body).unwrap_or_default(),
        }
    }

    fn journal_mirror(
        &self,
        args: &serde_json::Value,
        _output: &ToolOutput,
        call: &ToolCallId,
    ) -> Option<JournalEvent> {
        // The SAME private parser `execute` used, so the mirror and the echo cannot describe
        // different lists (docs/design/todo.md §4.4, todo-plan.md Task 3). `core` only calls
        // this on the `Ok` branch of a call `execute` already accepted with these exact `args`,
        // so `parse_todos` cannot fail here in practice — but the fallible route is honored
        // anyway (`.ok()?`) rather than assumed: a parse failure degrades to no mirror instead
        // of panicking, a strictly safer failure mode than unwrapping a call that "should never"
        // fail.
        let todos = parse_todos(args).ok()?;
        Some(JournalEvent::TodoUpdated {
            call: call.clone(),
            todos,
        })
    }
}

/// The first line of `body` — `render_todo_list`'s header, which already carries the item and
/// per-status counts (todo.md §3.2). Used to echo the same summary `render_call` states,
/// without re-deriving it.
fn first_line(body: &str) -> Option<String> {
    body.lines().next().map(|line| line.to_string())
}

/// Parses `args["todos"]` into the accepted list, implementing every row of todo.md §2.3's
/// table. Never panics: every failure mode is a `ToolFailure`, including a missing field, a
/// non-array `todos`, and a non-object item (Global Constraint 20 — content is untrusted).
///
/// The single parser both `Todo::execute` (the echo) and `Todo::journal_mirror` (the mirror)
/// call, so the two can never describe different lists (docs/design/todo.md §4.4).
fn parse_todos(args: &serde_json::Value) -> Result<Vec<TodoItem>, ToolFailure> {
    let todos_value = args
        .get("todos")
        .ok_or_else(|| ToolFailure::invalid_args("todo: missing required field \"todos\""))?;

    let array = todos_value
        .as_array()
        .ok_or_else(|| ToolFailure::invalid_args("todo: \"todos\" must be an array"))?;

    if array.len() > MAX_TODO_ITEMS {
        return Err(ToolFailure::invalid_args(format!(
            "todo: at most {MAX_TODO_ITEMS} items are allowed per call, got {}",
            array.len()
        )));
    }

    let mut accepted = Vec::with_capacity(array.len());
    for (index, item) in array.iter().enumerate() {
        let position = index + 1;

        let obj = item.as_object().ok_or_else(|| {
            ToolFailure::invalid_args(format!("todo: item {position} must be an object"))
        })?;

        let content = obj.get("content").and_then(|v| v.as_str()).ok_or_else(|| {
            ToolFailure::invalid_args(format!(
                "todo: item {position}'s \"content\" must be a string"
            ))
        })?;
        // ASCII whitespace only, trimmed — interior whitespace untouched (todo.md §2.3's own
        // table). `content.trim()` would also strip Unicode whitespace, which the spec does
        // not ask for.
        let trimmed = content.trim_matches(|c: char| c.is_ascii_whitespace());
        if trimmed.is_empty() {
            return Err(ToolFailure::invalid_args(format!(
                "todo: item {position}'s content is empty after trimming"
            )));
        }
        // `str::len()` is a byte count, never a char count — the cap is on bytes (todo.md
        // §2.5), and this comparison never slices `trimmed` at an offset, so it cannot land
        // mid-character regardless of where the boundary falls.
        if trimmed.len() > MAX_TODO_CONTENT_BYTES {
            return Err(ToolFailure::invalid_args(format!(
                "todo: item {position}'s content is {} bytes, over the {MAX_TODO_CONTENT_BYTES}-byte limit",
                trimmed.len()
            )));
        }

        let status_str = obj.get("status").and_then(|v| v.as_str()).ok_or_else(|| {
            ToolFailure::invalid_args(format!(
                "todo: item {position}'s \"status\" must be a string"
            ))
        })?;
        let status = TodoStatus::from_wire(status_str).ok_or_else(|| {
            ToolFailure::invalid_args(format!(
                "todo: item {position}'s status {status_str:?} is not one of the four legal \
                 values: {}",
                TodoStatus::NAMES.join(", ")
            ))
        })?;

        accepted.push(TodoItem {
            content: trimmed.to_string(),
            status,
        });
    }

    Ok(accepted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::local::LocalFsOperations;
    use crate::testutil::ctx;
    use hephaestus_events::ErrorClass;

    fn exec(args: serde_json::Value) -> Result<ToolOutput, ToolFailure> {
        let local = LocalFsOperations;
        let dir = std::env::temp_dir();
        let context = ctx(&dir, &local);
        Todo.execute(&context, args)
    }

    fn item(content: &str, status: &str) -> serde_json::Value {
        serde_json::json!({ "content": content, "status": status })
    }

    // ---- todo.md §2.3's table, one named test per row ----

    #[test]
    fn trim_strips_leading_and_trailing_ascii_whitespace_only() {
        let out = exec(serde_json::json!({
            "todos": [item("  \t a task \n ", "pending")]
        }))
        .unwrap();
        assert_eq!(
            out.body,
            "todo list accepted — 1 items (1 pending)\n[ ] 1. a task"
        );
    }

    #[test]
    fn trim_leaves_interior_whitespace_untouched() {
        let out = exec(serde_json::json!({
            "todos": [item("  a   task  with   gaps  ", "pending")]
        }))
        .unwrap();
        assert!(out.body.contains("a   task  with   gaps"));
    }

    #[test]
    fn empty_content_after_trim_is_rejected() {
        let err = exec(serde_json::json!({ "todos": [item("   \t  ", "pending")] })).unwrap_err();
        assert_eq!(err.class(), ErrorClass::InvalidRequest);
        assert!(err.message().contains("item 1"));
        assert!(err.message().contains("empty"));
    }

    #[test]
    fn order_is_preserved_exactly_as_submitted() {
        let out = exec(serde_json::json!({
            "todos": [item("third", "pending"), item("first", "pending"), item("second", "pending")]
        }))
        .unwrap();
        let lines: Vec<&str> = out.body.lines().skip(1).collect();
        assert_eq!(
            lines,
            vec!["[ ] 1. third", "[ ] 2. first", "[ ] 3. second"],
            "no sorting, ever — order is identity (todo.md §2.1)"
        );
    }

    #[test]
    fn duplicates_are_allowed() {
        let out = exec(serde_json::json!({
            "todos": [item("same text", "pending"), item("same text", "pending")]
        }))
        .unwrap();
        assert!(out.body.contains("2 items"));
        assert!(out.body.contains("[ ] 1. same text"));
        assert!(out.body.contains("[ ] 2. same text"));
    }

    #[test]
    fn status_parses_through_todo_status_from_wire() {
        let out = exec(serde_json::json!({
            "todos": [
                item("a", "pending"),
                item("b", "in_progress"),
                item("c", "completed"),
                item("d", "cancelled"),
            ]
        }))
        .unwrap();
        assert!(out.body.contains("[ ] 1. a"));
        assert!(out.body.contains("[~] 2. b"));
        assert!(out.body.contains("[x] 3. c"));
        assert!(out.body.contains("[-] 4. d"));
    }

    #[test]
    fn unrecognised_status_is_rejected_naming_the_value_and_all_four_legal_ones() {
        let err = exec(serde_json::json!({ "todos": [item("a task", "done")] })).unwrap_err();
        assert_eq!(err.class(), ErrorClass::InvalidRequest);
        assert!(err.message().contains("\"done\""), "{}", err.message());
        for legal in TodoStatus::NAMES {
            assert!(
                err.message().contains(legal),
                "message {:?} must name legal value {legal:?}",
                err.message()
            );
        }
    }

    #[test]
    fn caps_are_enforced_naming_the_limit_and_the_actual_count() {
        let todos: Vec<serde_json::Value> = (0..MAX_TODO_ITEMS + 1)
            .map(|n| item(&format!("item {n}"), "pending"))
            .collect();
        let err = exec(serde_json::json!({ "todos": todos })).unwrap_err();
        assert_eq!(err.class(), ErrorClass::InvalidRequest);
        assert!(
            err.message().contains(&MAX_TODO_ITEMS.to_string()),
            "{}",
            err.message()
        );
        assert!(
            err.message().contains(&(MAX_TODO_ITEMS + 1).to_string()),
            "{}",
            err.message()
        );
    }

    // ---- Additional required cases ----

    #[test]
    fn list_at_exactly_max_todo_items_is_accepted() {
        let todos: Vec<serde_json::Value> = (0..MAX_TODO_ITEMS)
            .map(|n| item(&format!("item {n}"), "pending"))
            .collect();
        let out = exec(serde_json::json!({ "todos": todos })).unwrap();
        assert!(out.body.contains(&format!("{MAX_TODO_ITEMS} items")));
    }

    #[test]
    fn list_one_over_max_todo_items_is_rejected() {
        let todos: Vec<serde_json::Value> = (0..MAX_TODO_ITEMS + 1)
            .map(|n| item(&format!("item {n}"), "pending"))
            .collect();
        assert!(exec(serde_json::json!({ "todos": todos })).is_err());
    }

    #[test]
    fn content_of_exactly_max_todo_content_bytes_is_accepted() {
        let content = "a".repeat(MAX_TODO_CONTENT_BYTES);
        let out = exec(serde_json::json!({ "todos": [item(&content, "pending")] })).unwrap();
        assert!(out.body.contains(&content));
    }

    #[test]
    fn content_one_byte_over_the_cap_is_rejected_at_a_byte_boundary() {
        let content = "a".repeat(MAX_TODO_CONTENT_BYTES + 1);
        let err = exec(serde_json::json!({ "todos": [item(&content, "pending")] })).unwrap_err();
        assert_eq!(err.class(), ErrorClass::InvalidRequest);
        assert!(err.message().contains(&MAX_TODO_CONTENT_BYTES.to_string()));
        assert!(
            err.message()
                .contains(&(MAX_TODO_CONTENT_BYTES + 1).to_string())
        );
    }

    #[test]
    fn multibyte_content_at_and_over_the_cap_never_panics_and_never_splits_a_char() {
        // A 2-byte-per-character string (é, U+00E9) whose byte length lands exactly on
        // MAX_TODO_CONTENT_BYTES when MAX_TODO_CONTENT_BYTES is even, and one byte over when
        // it is odd padded with one ascii byte — either way this exercises a cap comparison
        // against content whose byte length and char count diverge, and confirms neither the
        // accept nor the reject path ever indexes `content` at a non-char-boundary (which
        // would panic in Rust on a `&str`).
        let pair = "é"; // 2 bytes, 1 char
        let mut over = String::new();
        while over.len() <= MAX_TODO_CONTENT_BYTES {
            over.push_str(pair);
        }
        assert!(over.len() > MAX_TODO_CONTENT_BYTES);

        let err = exec(serde_json::json!({ "todos": [item(&over, "pending")] })).unwrap_err();
        assert_eq!(err.class(), ErrorClass::InvalidRequest);
        // The message itself must be well-formed UTF-8 text (guaranteed by `String`, but the
        // real assertion is that building it never panicked above) and must not embed a
        // truncated copy of `over` — only the byte counts.
        assert!(err.message().contains(&over.len().to_string()));

        let mut at_cap = String::new();
        while at_cap.len() + pair.len() <= MAX_TODO_CONTENT_BYTES {
            at_cap.push_str(pair);
        }
        // Pad to exactly the cap with single-byte ascii if the multibyte string undershoots.
        while at_cap.len() < MAX_TODO_CONTENT_BYTES {
            at_cap.push('a');
        }
        assert_eq!(at_cap.len(), MAX_TODO_CONTENT_BYTES);
        let out = exec(serde_json::json!({ "todos": [item(&at_cap, "pending")] })).unwrap();
        assert!(out.body.contains("1 items"));
    }

    #[test]
    fn empty_todos_array_is_accepted_and_renders_the_cleared_form() {
        let out = exec(serde_json::json!({ "todos": [] })).unwrap();
        assert_eq!(out.body, "todo list cleared — 0 items");
    }

    #[test]
    fn missing_todos_field_is_a_tool_failure_not_a_panic() {
        let err = exec(serde_json::json!({})).unwrap_err();
        assert_eq!(err.class(), ErrorClass::InvalidRequest);
        assert!(err.message().contains("todos"));
    }

    #[test]
    fn non_array_todos_is_a_tool_failure_not_a_panic() {
        let err = exec(serde_json::json!({ "todos": "not an array" })).unwrap_err();
        assert_eq!(err.class(), ErrorClass::InvalidRequest);
        assert!(err.message().contains("array"));
    }

    #[test]
    fn non_object_item_is_a_tool_failure_not_a_panic() {
        let err = exec(serde_json::json!({ "todos": [1, 2, 3] })).unwrap_err();
        assert_eq!(err.class(), ErrorClass::InvalidRequest);
        assert!(err.message().contains("item 1"));
    }

    #[test]
    fn null_args_is_a_tool_failure_not_a_panic() {
        let err = exec(serde_json::Value::Null).unwrap_err();
        assert_eq!(err.class(), ErrorClass::InvalidRequest);
    }

    #[test]
    fn execute_never_uses_a_local_format_to_build_the_list_body() {
        // Global Constraint 18: `render_todo_list` is the only renderer. This is exercised
        // structurally, not just by this test, via `grep -c 'format!'` in the plan's own done
        // criterion (todo-plan.md Task 2); this test pins the observable behaviour that
        // matters — the accepted-list body byte-for-byte matches `render_todo_list`'s own
        // output for the same input.
        let todos = vec![TodoItem {
            content: "match me".to_string(),
            status: TodoStatus::Pending,
        }];
        let out = exec(serde_json::json!({ "todos": [item("match me", "pending")] })).unwrap();
        assert_eq!(out.body, render_todo_list(&todos));
    }

    #[test]
    fn execute_sets_no_eviction_hint() {
        let out = exec(serde_json::json!({ "todos": [item("a", "pending")] })).unwrap();
        assert!(out.eviction_hint.is_none());
    }

    // ---- journal_mirror (todo-plan.md Task 3, docs/design/todo.md §4.4) ----

    #[test]
    fn journal_mirror_carries_the_same_list_execute_echoed() {
        let args = serde_json::json!({
            "todos": [item("a", "pending"), item("b", "completed")]
        });
        let out = exec(args.clone()).unwrap();
        let call = ToolCallId::new("c1");

        let mirror = Todo.journal_mirror(&args, &out, &call);
        match mirror {
            Some(JournalEvent::TodoUpdated {
                call: mirrored_call,
                todos,
            }) => {
                assert_eq!(mirrored_call, call);
                // The mirror and the echo must describe the same list — asserted by rendering
                // the mirror's list through the SAME `render_todo_list` and comparing it
                // byte-for-byte to `execute`'s own `ToolOutput::body`, rather than comparing
                // the `Vec<TodoItem>` structurally (which would miss a renderer divergence).
                assert_eq!(render_todo_list(&todos), out.body);
            }
            other => panic!("expected Some(JournalEvent::TodoUpdated {{ .. }}), got {other:?}"),
        }
    }

    #[test]
    fn journal_mirror_on_an_empty_list_still_returns_some_with_an_empty_vec() {
        let args = serde_json::json!({ "todos": [] });
        let out = exec(args.clone()).unwrap();
        let call = ToolCallId::new("c1");

        match Todo.journal_mirror(&args, &out, &call) {
            Some(JournalEvent::TodoUpdated { todos, .. }) => assert!(todos.is_empty()),
            other => panic!("expected Some(JournalEvent::TodoUpdated {{ .. }}), got {other:?}"),
        }
    }

    #[test]
    fn journal_mirror_on_args_it_would_have_rejected_returns_none_rather_than_panicking() {
        // `core` only calls `journal_mirror` on the `Ok` branch (todo.md §4.4: "only a success
        // can mirror" — the parameter is `&ToolOutput`, which exists only there), so this
        // input never actually reaches the trait method in production. Exercised anyway
        // because `parse_todos`'s `Result` is threaded through `.ok()?` rather than unwrapped,
        // and that route must degrade instead of panic if it is ever hit.
        let args = serde_json::json!({ "todos": "not an array" });
        let out = ToolOutput::plain("irrelevant");
        let call = ToolCallId::new("c1");
        assert!(Todo.journal_mirror(&args, &out, &call).is_none());
    }

    // ---- render_call / render_result ----

    #[test]
    fn render_call_reports_item_and_done_counts() {
        let args = serde_json::json!({
            "todos": [item("a", "completed"), item("b", "pending"), item("c", "completed")]
        });
        assert_eq!(Todo.render_call(&args), "todo: 3 items, 2 done");
    }

    #[test]
    fn render_call_on_null_does_not_panic() {
        assert_eq!(
            Todo.render_call(&serde_json::Value::Null),
            "todo: <invalid args>"
        );
    }

    #[test]
    fn render_call_on_malformed_args_does_not_panic() {
        assert!(!Todo.render_call(&serde_json::json!({})).is_empty());
        assert!(
            !Todo
                .render_call(&serde_json::json!({ "todos": "oops" }))
                .is_empty()
        );
    }

    #[test]
    fn render_result_echoes_the_header_line() {
        let body = render_todo_list(&[TodoItem {
            content: "x".to_string(),
            status: TodoStatus::Pending,
        }]);
        let out = Todo.render_result(&serde_json::Value::Null, ResultView::Ok { body: &body });
        assert_eq!(out, "todo list accepted — 1 items (1 pending)");
    }

    #[test]
    fn render_result_on_null_args_does_not_panic() {
        let failed = ResultView::Failed {
            class: ErrorClass::ToolFailure,
            message: "boom",
        };
        assert_eq!(Todo.render_result(&serde_json::Value::Null, failed), "boom");
    }

    #[test]
    fn input_schema_serializes_identically_across_calls() {
        let a = serde_json::to_string(&Todo.input_schema()).unwrap();
        let b = serde_json::to_string(&Todo.input_schema()).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn input_schema_has_the_two_field_object_shape() {
        let schema = Todo.input_schema();
        assert_eq!(schema["type"], serde_json::json!("object"));
        assert_eq!(schema["required"], serde_json::json!(["todos"]));
        assert_eq!(
            schema["properties"]["todos"]["type"],
            serde_json::json!("array")
        );
        let item_schema = &schema["properties"]["todos"]["items"];
        assert_eq!(item_schema["type"], serde_json::json!("object"));
        assert_eq!(
            item_schema["required"],
            serde_json::json!(["content", "status"])
        );
        assert_eq!(
            item_schema["properties"]["status"]["enum"],
            serde_json::json!(TodoStatus::NAMES)
        );
    }

    // ---- The provenance mechanism (Global Constraint 10, ported per-module) ----

    #[test]
    fn every_const_has_a_provenance_comment() {
        let source = include_str!("todo.rs");
        let lines: Vec<&str> = source.lines().collect();

        let mut constants_checked = 0;
        for (index, line) in lines.iter().enumerate() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with("pub const") {
                continue;
            }
            constants_checked += 1;

            // Skip over attribute lines immediately above the constant (e.g.
            // `#[allow(dead_code)]`, needed here because todo-plan.md Task 3 is what first
            // constructs a `Todo`, so `cargo clippy -D warnings` would otherwise flag these as
            // unused before that task lands) — the doc comment block a reader sees still sits
            // above the attribute, not between it and the constant.
            let mut cursor = index;
            while cursor > 0 && lines[cursor - 1].trim_start().starts_with("#[") {
                cursor -= 1;
            }

            let mut doc_lines: Vec<&str> = Vec::new();
            while cursor > 0 {
                let prev = lines[cursor - 1].trim_start();
                if prev.starts_with("///") {
                    doc_lines.push(prev);
                    cursor -= 1;
                } else {
                    break;
                }
            }

            assert!(
                !doc_lines.is_empty(),
                "constant `{trimmed}` (line {}) has no doc comment at all",
                index + 1
            );
            assert!(
                doc_lines.iter().any(|doc| doc.contains("PROVENANCE:")),
                "constant `{trimmed}` (line {}) has no PROVENANCE: comment",
                index + 1
            );
        }

        assert_eq!(
            constants_checked, 3,
            "expected exactly 3 constants (MAX_TODO_ITEMS, MAX_TODO_CONTENT_BYTES, \
             MAX_TODO_RESULT_BYTES), found {constants_checked}"
        );
    }
}
