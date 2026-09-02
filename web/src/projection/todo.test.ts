// `projection/todo.ts`'s own tests (todo-plan.md Task 7): the TypeScript twin of
// `hephaestus_events::todo_list_is_live` (Global Constraint 19), proven against the SHARED
// test-case table `web/tests/fixtures/todo-liveness-cases.json` -- the same five cases
// `crates/events/src/todo.rs`'s own `todo_list_is_live_cases` test asserts by hand (empty,
// all-completed, all-cancelled, a mix of completed and cancelled, one pending among completed
// ones) -- so a divergence between the two languages' predicates shows up as this side's test
// failing against a table the Rust side already agreed to, rather than two independent `if`
// chains that happen to agree today.
import { describe, expect, it } from "vitest";

import { todoListIsLive, todoProgress } from "./todo";
import cases from "../../tests/fixtures/todo-liveness-cases.json";
import type { TodoItem } from "../wire/generated/TodoItem";

interface LivenessCase {
  readonly name: string;
  readonly todos: readonly TodoItem[];
  readonly expected: boolean;
}

describe("todoListIsLive -- the TypeScript twin of hephaestus_events::todo_list_is_live (Global Constraint 19, todo-plan.md)", () => {
  for (const testCase of cases as unknown as LivenessCase[]) {
    it(`${testCase.name}: expected ${testCase.expected}`, () => {
      expect(todoListIsLive(testCase.todos)).toBe(testCase.expected);
    });
  }

  it("has exactly the five named cases todo.rs's own test asserts by hand", () => {
    const names = (cases as unknown as LivenessCase[]).map((c) => c.name);
    expect(names).toEqual(["empty", "all_completed", "all_cancelled", "mixed_done", "one_pending"]);
  });
});

describe("todoProgress -- todo.md §6.2 item 3's 'N of M done' line, the counting half", () => {
  it("counts only completed items as done; cancelled counts toward the total but not the numerator", () => {
    const todos: TodoItem[] = [
      { content: "a", status: "completed" },
      { content: "b", status: "in_progress" },
      { content: "c", status: "pending" },
      { content: "d", status: "cancelled" },
    ];
    expect(todoProgress(todos)).toEqual({ done: 1, total: 4 });
  });

  it("an empty list is 0 of 0", () => {
    expect(todoProgress([])).toEqual({ done: 0, total: 0 });
  });

  it("every item completed is N of N", () => {
    const todos: TodoItem[] = [
      { content: "a", status: "completed" },
      { content: "b", status: "completed" },
    ];
    expect(todoProgress(todos)).toEqual({ done: 2, total: 2 });
  });
});
