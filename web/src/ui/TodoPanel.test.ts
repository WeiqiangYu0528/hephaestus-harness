// `ui/TodoPanel.tsx`'s own pure functions (todo-plan.md Task 7): the visibility predicate, the
// "N of M done" line, and the sanitizer seam -- plus, since the macOS restyle (T7), the per-status
// marker table and the panel's markup. No DOM (Global Constraint 13, `vitest.config.ts`'s own
// `environment: "node"` ruling): the panel holds no hooks, so `react-dom/server`'s
// `renderToStaticMarkup` (the pattern `ui/Composer.test.ts` and `ui/App.test.ts` use) renders the
// whole component, with `createElement` because this file is `.ts`.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { TODO_ROW_STYLE, TodoPanel, sanitizeTodoContent, todoPanelVisible, todoProgressLine } from "./TodoPanel";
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

// ---------------------------------------------------------------------------------------
// The macOS restyle (docs/plans/ui-mac-native-plan.md, T7): 13px rows, a tick / spinner / ring /
// cross marker per status, and the hooks `tests/e2e/todo.spec.ts` reads.
// ---------------------------------------------------------------------------------------

describe("TODO_ROW_STYLE -- one marker per status, coloured by role", () => {
  it("is a total record over the four statuses", () => {
    expect(Object.keys(TODO_ROW_STYLE).sort()).toEqual(["cancelled", "completed", "in_progress", "pending"]);
  });

  it("done: a text-good tick, the text muted and struck through (the T7 brief)", () => {
    expect(TODO_ROW_STYLE.completed.marker).toBe("check");
    expect(TODO_ROW_STYLE.completed.markerClass).toContain("text-good");
    expect(TODO_ROW_STYLE.completed.textClass).toContain("text-muted");
    expect(TODO_ROW_STYLE.completed.textClass).toContain("line-through");
  });

  it("in progress: a spinning text-live spinner -- it IS something happening right now -- and strong ink", () => {
    expect(TODO_ROW_STYLE.in_progress.marker).toBe("spinner");
    expect(TODO_ROW_STYLE.in_progress.markerClass).toContain("animate-spin");
    expect(TODO_ROW_STYLE.in_progress.markerClass).toContain("text-live");
    // `index.css`'s reduced-motion rule shortens durations but cannot stop an INFINITE animation,
    // so the spinner opts out outright.
    expect(TODO_ROW_STYLE.in_progress.markerClass).toContain("motion-reduce:animate-none");
    expect(TODO_ROW_STYLE.in_progress.textClass).toContain("text-strong");
  });

  it("pending: an empty ring outlined in border-rule-strong, the text in body ink", () => {
    expect(TODO_ROW_STYLE.pending.marker).toBe("circle");
    expect(TODO_ROW_STYLE.pending.markerClass).toContain("border-rule-strong");
    expect(TODO_ROW_STYLE.pending.textClass).toContain("text-body");
  });

  it("cancelled: a faint cross and struck, muted text -- told apart from done by the marker, not the text", () => {
    expect(TODO_ROW_STYLE.cancelled.marker).toBe("cross");
    expect(TODO_ROW_STYLE.cancelled.markerClass).toContain("text-faint");
    expect(TODO_ROW_STYLE.cancelled.textClass).toContain("line-through");
  });

  it("no status wears the accent or a retired heat/steel/bad name (the colour roles: accent is the user's own voice)", () => {
    for (const style of Object.values(TODO_ROW_STYLE)) {
      expect(`${style.markerClass} ${style.textClass}`).not.toMatch(/accent|heat|steel|text-bad|bg-bad/);
    }
  });
});

function renderPanel(todos: readonly TodoItem[] | null): string {
  return renderToStaticMarkup(createElement(TodoPanel, { todos }));
}

describe("TodoPanel markup -- hooks, section frame and rows", () => {
  const ALL_FOUR = [item("done thing", "completed"), item("current thing", "in_progress"), item("later thing", "pending"), item("dropped thing", "cancelled")];

  it("renders nothing at all for a list that is not live (todo.md §6.2 item 1: auto-hide)", () => {
    expect(renderPanel(null)).toBe("");
    expect(renderPanel([])).toBe("");
    expect(renderPanel([item("a", "completed"), item("b", "cancelled")])).toBe("");
  });

  it("keeps data-todo-panel on the OUTERMOST element and draws the Plan section with the 'N of M done' figure", () => {
    const markup = renderPanel(ALL_FOUR);
    expect(markup.startsWith("<div data-todo-panel")).toBe(true);
    expect(markup).toContain('data-bench-panel="plan"');
    expect(markup).toContain(">Plan<");
    expect(markup).toContain("1 of 4 done");
  });

  it("keeps one data-todo-status row per item, in list order, carrying the raw wire status", () => {
    const statuses = [...renderPanel(ALL_FOUR).matchAll(/data-todo-status="(\w+)"/g)].map((m) => m[1]);
    expect(statuses).toEqual(["completed", "in_progress", "pending", "cancelled"]);
  });

  it("rows are 13px on an 18px line", () => {
    const rows = renderPanel(ALL_FOUR).match(/<li\b[^>]*>/g) ?? [];
    expect(rows).toHaveLength(4);
    for (const row of rows) {
      expect(row).toContain("text-[13px]");
      expect(row).toContain("leading-[18px]");
    }
  });

  it("draws each status's marker: tick (text-good), spinner (animate-spin text-live), ring (border-rule-strong), cross (text-faint)", () => {
    const rows = renderPanel(ALL_FOUR).split("<li").slice(1);
    expect(rows).toHaveLength(4);
    const [done, current, later, dropped] = rows as [string, string, string, string];
    expect(done).toContain("lucide-check");
    expect(done).toContain("text-good");
    expect(current).toContain("lucide-loader-circle");
    expect(current).toContain("animate-spin");
    expect(current).toContain("text-live");
    expect(later).not.toContain("<svg");
    expect(later).toContain("rounded-full");
    expect(later).toContain("border-rule-strong");
    expect(dropped).toContain("lucide-x");
    expect(dropped).toContain("text-faint");
  });

  it("every marker is decorative: aria-hidden, so the row's own text is what a screen reader reads", () => {
    const markup = renderPanel(ALL_FOUR);
    expect(markup.match(/<svg[^>]*aria-hidden="true"/g)).toHaveLength(3);
    expect(markup).toContain('<span aria-hidden="true" class="block h-3 w-3 rounded-full');
  });

  it("done text is struck through and muted; the in-progress text is strong", () => {
    const [done, current] = renderPanel(ALL_FOUR).split("<li").slice(1) as [string, string];
    expect(done).toMatch(/<span class="[^"]*text-muted[^"]*line-through[^"]*"[^>]*>done thing<\/span>/);
    expect(current).toMatch(/<span class="[^"]*text-strong[^"]*"[^>]*>current thing<\/span>/);
  });

  it("row content is model-authored and crosses the sanitizer: a bidi override is escaped in the markup", () => {
    const markup = renderPanel([item("safe‮dangerous-looking", "pending")]);
    expect(markup).not.toContain("‮");
    expect(markup).toContain("⟨U+202E⟩");
  });

  it("carries no retired class names, no uppercase and no unicode checkbox glyphs", () => {
    const markup = renderPanel(ALL_FOUR);
    expect(markup).not.toMatch(/(?:text|bg|border)-(?:heat|steel|bad|accent)\b/);
    expect(markup).not.toMatch(/\buppercase\b/);
    for (const glyph of ["☐", "◐", "☑", "⊘"]) {
      expect(markup).not.toContain(glyph);
    }
  });
});
