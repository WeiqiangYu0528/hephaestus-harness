// The `task` tool card's child row (subagents-plan.md Task 10, subagents.md §10.1 items 1-3) --
// the one DOM-shaped test this task's brief asks for, done the way `Markdown.test.ts` already
// established for this codebase (that file's own header doc): `ToolCard` is a hook-free function
// component (no `useState`/`useEffect` anywhere in `ToolCard.tsx`), so it can be called directly
// as `ToolCard({ card, onWatch })` and its returned element tree walked BY HAND -- no jsdom, no
// renderer (Global Constraint 13, `vitest.config.ts`'s own `environment: "node"` ruling). Unlike
// `Markdown.tsx`, `ToolCard.tsx` invokes no nested FUNCTION components of its own (the child row
// is inlined, not a separate component) -- react-markdown's own elements are the only reason
// `Markdown.test.ts`'s `expand` has to CALL what it finds; a plain recursive search over
// `props.children` is enough here.
import type { ReactNode } from "react";
import { isValidElement } from "react";
import { describe, expect, it } from "vitest";

import { ToolCard } from "./ToolCard";
import type { ToolCard as ToolCardModel } from "../runtime/store";
import type { SessionId } from "../wire/generated/SessionId";
import type { ToolCallId } from "../wire/generated/ToolCallId";

function baseCard(overrides: Partial<ToolCardModel> = {}): ToolCardModel {
  return {
    call: "c1" as ToolCallId,
    name: "task",
    summary: "audit the repo for dead code",
    state: { kind: "running" },
    index: 1,
    durationMs: null,
    exitCode: null,
    child: null,
    ranUnaskedInAuto: false,
    ...overrides,
  };
}

/** The first element anywhere under `node` whose props carry `attr` as a key, depth-first --
 * `undefined` if none does. `ToolCard`'s own return value is intrinsic elements all the way
 * down, so recursing on `props.children` alone (no `Markdown.test.ts`-style function-component
 * invocation) is a complete walk. */
function findByAttr(node: ReactNode, attr: string): Record<string, unknown> | undefined {
  if (node === null || node === undefined || typeof node === "boolean" || typeof node === "string" || typeof node === "number") {
    return undefined;
  }
  if (Array.isArray(node)) {
    for (const child of node as readonly ReactNode[]) {
      const found = findByAttr(child, attr);
      if (found !== undefined) {
        return found;
      }
    }
    return undefined;
  }
  if (isValidElement(node)) {
    const props = node.props as Record<string, unknown>;
    if (attr in props) {
      return props;
    }
    return findByAttr(props.children as ReactNode, attr);
  }
  return undefined;
}

describe("ToolCard's child row (subagents.md §10.1 items 1-3)", () => {
  it("renders no child row at all when card.child is null (an ordinary tool card, unchanged)", () => {
    const el = ToolCard({ card: baseCard() });
    expect(findByAttr(el, "data-tool-child")).toBeUndefined();
  });

  it("renders the description, the shortened child session id, and a running status dot", () => {
    const card = baseCard({
      child: { session: "s-child-0123456789abcdef" as SessionId, description: "audit the repo for dead code", status: "running" },
    });
    const el = ToolCard({ card, onWatch: () => {} });
    const row = findByAttr(el, "data-tool-child");
    expect(row).toBeDefined();
    // The description and the child id, shortened (not the full id) -- both are text content
    // under the row, asserted the same way `Markdown.test.ts`'s own `text()` helper would (this
    // row has no further nested elements to walk, so a direct render of its children is enough).
    const text = JSON.stringify(row);
    expect(text).toContain("audit the repo for dead code");
    expect(text).toContain("s-child-"); // the shortened (first 8 chars) id, never the full one.
    expect(text).not.toContain("s-child-0123456789abcdef");
  });

  it.each(["running", "background", "completed", "failed", "aborted"] as const)(
    "the watch button carries data-child-status=%s, one distinct value per status",
    (status) => {
      const card = baseCard({ child: { session: "s-child" as SessionId, description: "d", status } });
      const el = ToolCard({ card, onWatch: () => {} });
      const button = findByAttr(el, "data-child-status");
      expect(button).toBeDefined();
      expect(button?.["data-child-status"]).toBe(status);
    },
  );

  // concurrent-turns-plan.md Task 11 (concurrent-turns.md §9.1 item 3's own wording, verbatim):
  // the ONE state whose control text says more than "watch" -- a detached child is running
  // WITHOUT the parent's own turn waiting on it, which is the fact this row exists to add.
  it("background's watch button spells out 'running in background', every other status stays plain 'watch'", () => {
    const backgroundCard = baseCard({ child: { session: "s-child" as SessionId, description: "d", status: "background" } });
    const backgroundButton = findByAttr(ToolCard({ card: backgroundCard, onWatch: () => {} }), "data-child-status");
    expect(JSON.stringify(backgroundButton)).toContain("running in background");

    for (const status of ["running", "completed", "failed", "aborted"] as const) {
      const card = baseCard({ child: { session: "s-child" as SessionId, description: "d", status } });
      const button = findByAttr(ToolCard({ card, onWatch: () => {} }), "data-child-status");
      expect(JSON.stringify(button)).not.toContain("running in background");
    }
  });

  it("clicking watch calls onWatch with exactly the child's own session id", () => {
    const calls: SessionId[] = [];
    const card = baseCard({ child: { session: "s-child-target" as SessionId, description: "d", status: "completed" } });
    const el = ToolCard({ card, onWatch: (session) => calls.push(session) });
    const button = findByAttr(el, "data-child-status");
    (button?.onClick as (() => void) | undefined)?.();
    expect(calls).toEqual(["s-child-target"]);
  });

  it("with no onWatch handler, the row still renders but the watch button is omitted", () => {
    const card = baseCard({ child: { session: "s-child" as SessionId, description: "d", status: "running" } });
    const el = ToolCard({ card }); // no `onWatch` at all.
    expect(findByAttr(el, "data-tool-child")).toBeDefined();
    expect(findByAttr(el, "data-child-status")).toBeUndefined();
  });

  it("a task call with no description yet (child: null) shows no row -- the card itself is untouched", () => {
    const card = baseCard({ name: "task", child: null });
    const el = ToolCard({ card });
    expect(findByAttr(el, "data-tool-name")).toMatchObject({ "data-tool-name": "task" });
    expect(findByAttr(el, "data-tool-child")).toBeUndefined();
  });
});
