// `ui/TodoPanel.tsx`'s own pure functions (todo-plan.md Task 7): the visibility predicate, the
// "N of M done" line, and the sanitizer seam. No DOM, no renderer (Global Constraint 13,
// `vitest.config.ts`'s own `environment: "node"` ruling) -- the same split `DiffPanel.test.ts`/
// `Transcript.test.ts` already establish for a `ui/` component with no state worth calling as a
// plain function.
import { describe, expect, it } from "vitest";

import { sanitizeTodoContent, todoPanelVisible, todoProgressLine } from "./TodoPanel";
import type { TodoItem } from "../wire/generated/TodoItem";

function item(content: string, status: TodoItem["status"]): TodoItem {
  return { content, status };
}

describe("todoPanelVisible -- auto-hide (todo.md §6.2 item 1, Global Constraint 19)", () => {
  it("is false for null -- no session, or no `todo` call has ever landed", () => {
    expect(todoPanelVisible(null)).toBe(false);
  });

  it("is false for an empty list", () => {
    expect(todoPanelVisible([])).toBe(false);
  });

  it("is false when every item is completed or cancelled", () => {
    expect(todoPanelVisible([item("a", "completed"), item("b", "cancelled")])).toBe(false);
  });

  it("is true with one pending item among completed ones", () => {
    expect(todoPanelVisible([item("a", "completed"), item("b", "pending")])).toBe(true);
  });

  it("is true with one in-progress item", () => {
    expect(todoPanelVisible([item("a", "in_progress")])).toBe(true);
  });
});

describe("todoProgressLine -- 'N of M done' (todo.md §6.2 item 3)", () => {
  it("counts completed items against the total; cancelled counts toward neither the numerator", () => {
    const todos = [item("a", "completed"), item("b", "in_progress"), item("c", "pending"), item("d", "cancelled")];
    expect(todoProgressLine(todos)).toBe("1 of 4 done");
  });

  it("zero done of a fresh list", () => {
    expect(todoProgressLine([item("a", "pending")])).toBe("0 of 1 done");
  });

  it("a fully completed list reads N of N", () => {
    expect(todoProgressLine([item("a", "completed"), item("b", "completed")])).toBe("2 of 2 done");
  });
});

describe("sanitizeTodoContent -- Constraint 20: todo content is untrusted, model-authored input", () => {
  it("escapes a U+202E right-to-left override rather than passing it through verbatim", () => {
    const withOverride = "safe‮dangerous-looking";
    const safe = sanitizeTodoContent(withOverride);
    expect(safe).not.toContain("‮");
  });

  it("leaves ordinary ASCII content untouched", () => {
    expect(sanitizeTodoContent("write the tests")).toBe("write the tests");
  });
});
