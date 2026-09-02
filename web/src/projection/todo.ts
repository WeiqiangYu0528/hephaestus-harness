// The TypeScript twin of `hephaestus_events::todo_list_is_live`
// (`crates/events/src/todo.rs`, docs/design/todo.md §5.3) -- Global Constraint 19
// (docs/plans/todo-plan.md): "the panel's hide predicate and the re-injection's skip predicate
// are one function." They are in different languages, so "one function" means one Rust
// predicate with a byte-identical TypeScript twin here, proven equivalent by a shared
// test-case table (`web/tests/fixtures/todo-liveness-cases.json`) both `todo.test.ts` (this
// module's own test) and `crates/events/src/todo.rs`'s own `todo_list_is_live_cases` test read,
// rather than two independent `if` chains that happen to agree today.
//
// Pure, no React, no IO (Global Constraint 14's `projection/` row) -- `ui/TodoPanel.tsx`
// (todo-plan.md Task 7, todo.md §6.2) is the one place this drives a render decision, reached
// only through `runtime/store.ts`'s re-export (Constraint 14's `ui/` row: a `projection/` VALUE
// reaches `ui/` through `runtime/store.ts` alone).
import type { TodoItem } from "../wire/generated/TodoItem";

/** `false` for an empty list and for a list where every item is `completed` or `cancelled` --
 * there is no outstanding work to remember (docs/design/todo.md §5.3's skip table,
 * `hephaestus_events::todo_list_is_live`'s own doc, verbatim). Mirrors the Rust
 * `.iter().any(|item| !matches!(item.status, Completed | Cancelled))` exactly: TypeScript's
 * `.some(...)` over the same two-status exclusion, no third state, no synonym table. */
export function todoListIsLive(todos: readonly TodoItem[]): boolean {
  return todos.some((item) => item.status !== "completed" && item.status !== "cancelled");
}

/** The panel's progress counter (docs/design/todo.md §6.2 item 3: "one progress line -- '2 of 5
 * done'"). `done` counts `completed` only -- a `cancelled` item is abandoned, not done, and
 * folding it into the numerator would overstate progress; it still counts toward `total`,
 * because it was still a real item on the plan. */
export function todoProgress(todos: readonly TodoItem[]): { readonly done: number; readonly total: number } {
  const done = todos.filter((item) => item.status === "completed").length;
  return { done, total: todos.length };
}
