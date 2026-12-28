// The tool-call card: its header and status, its code blocks, its honesty labels, and the compact
// shape a `task` (subagent) call takes (subagents-plan.md Task 10, subagents.md §10.1 items 1-3) --
// tested the way `Markdown.test.ts` already established for this codebase (that file's own header
// doc). `ToolCard` itself is hook-free. These tests walk its immediate React tree by hand.
// The nested output disclosure is exercised with a real command in the Playwright suite.
import type { ReactNode } from "react";
import { isValidElement } from "react";
import { describe, expect, it } from "vitest";

import { IconAgents, IconCheck, IconSpinner, IconWarning } from "./icons";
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

/** A non-task card: the ordinary shape. */
function bashCard(overrides: Partial<ToolCardModel> = {}): ToolCardModel {
  return baseCard({ name: "bash", summary: "ls -la", ...overrides });
}

/** The first element anywhere under `node` whose props carry `attr` as a key, depth-first --
 * `undefined` if none does. */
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

/** Every element under `node` satisfying `predicate`, depth-first. */
function collect(node: ReactNode, predicate: (element: { readonly type: unknown; readonly props: Record<string, unknown> }) => boolean): Record<string, unknown>[] {
  if (node === null || node === undefined || typeof node === "boolean" || typeof node === "string" || typeof node === "number") {
    return [];
  }
  if (Array.isArray(node)) {
    return (node as readonly ReactNode[]).flatMap((child) => collect(child, predicate));
  }
  if (isValidElement(node)) {
    const props = node.props as Record<string, unknown>;
    const here = predicate({ type: node.type, props }) ? [props] : [];
    return [...here, ...collect(props.children as ReactNode, predicate)];
  }
  return [];
}

function hasType(node: ReactNode, type: unknown): boolean {
  return collect(node, (element) => element.type === type).length > 0;
}

/** All the text under `node`, in order -- what a sighted or a screen-reader user could read. */
function textOf(node: ReactNode): string {
  if (node === null || node === undefined || typeof node === "boolean") {
    return "";
  }
  if (typeof node === "string" || typeof node === "number") {
    return String(node);
  }
  if (Array.isArray(node)) {
    return (node as readonly ReactNode[]).map(textOf).join("");
  }
  if (isValidElement(node)) {
    return textOf((node.props as Record<string, unknown>).children as ReactNode);
  }
  return "";
}

/** Every `className` string under `node`. */
function classNames(node: ReactNode): string[] {
  return collect(node, (element) => typeof element.props.className === "string").map((props) => props.className as string);
}

describe("the ordinary tool card", () => {
  it("is a status region carrying the data-* the e2e suite reads, from the card's own raw fields", () => {
    const el = ToolCard({ card: bashCard({ state: { kind: "ok", preview: ["x"] } }) });
    expect(isValidElement(el)).toBe(true);
    const props = (el as { props: Record<string, unknown> }).props;
    expect(props.role).toBe("status");
    expect(props["data-chat-kind"]).toBe("tool");
    expect(props["data-tool-state"]).toBe("ok");
    expect(props["data-tool-name"]).toBe("bash");
  });

  it("is a raised card at 12px with no border of its own", () => {
    const className = ((ToolCard({ card: bashCard() }) as { props: Record<string, unknown> }).props.className as string).split(" ");
    for (const wanted of ["rounded-card", "bg-surface-card", "px-3", "py-2", "text-[12px]"]) {
      expect(className, wanted).toContain(wanted);
    }
  });

  it("opens with the tool's name and no numbered '01 — BASH' header", () => {
    const text = textOf(ToolCard({ card: bashCard({ index: 3 }) }));
    expect(text).toContain("bash");
    expect(text).not.toMatch(/\d\d\s*[—-]/);
    expect(text).not.toMatch(/\bBASH\b/);
    // the name is a mono, muted label
    const [nameProps] = collect(ToolCard({ card: bashCard() }), (element) => typeof element.props.className === "string" && (element.props.className as string).includes("font-mono") && (element.props.className as string).includes("text-muted"));
    expect(textOf(nameProps?.children as ReactNode)).toBe("bash");
  });

  it("shows the command in a code block, with a muted '$ ' prefix for bash only", () => {
    const bash = ToolCard({ card: bashCard({ summary: "cargo test" }) });
    expect(textOf(bash)).toContain("$ cargo test");
    const read = ToolCard({ card: baseCard({ name: "read", summary: "src/main.rs" }) });
    expect(textOf(read)).toContain("src/main.rs");
    expect(textOf(read)).not.toContain("$ ");
  });

  it("shows no command block at all for a call with no args summary", () => {
    const text = textOf(ToolCard({ card: bashCard({ summary: "" }) }));
    expect(text).not.toContain("$ ");
  });

  it("every code surface is monospace: the command block and the output block use font-mono, and nothing uses the sans label face", () => {
    const el = ToolCard({ card: bashCard({ state: { kind: "ok", preview: ["line one", "line two"] } }) });
    const codeBlocks = collect(el, (element) => typeof element.props.className === "string" && (element.props.className as string).includes("bg-surface-well"));
    expect(codeBlocks.length).toBe(2); // the command, and the output
    for (const block of codeBlocks) {
      expect(block.className as string).toContain("font-mono");
      expect(block.className as string).toContain("text-[12px]");
      expect(block.className as string).toContain("rounded-[8px]");
    }
    for (const className of classNames(el)) {
      expect(className).not.toContain("font-label");
    }
  });

  it("an ok call shows its preview lines in an output block, joined by newlines", () => {
    const el = ToolCard({ card: bashCard({ state: { kind: "ok", preview: ["line one", "line two"] } }) });
    const pre = collect(el, (element) => element.type === "pre");
    expect(pre).toHaveLength(1);
    expect(textOf(pre[0]?.children as ReactNode)).toBe("line one\nline two");
  });

  it("an ok call with no preview lines draws no output block", () => {
    expect(collect(ToolCard({ card: bashCard({ state: { kind: "ok", preview: [] } }) }), (e) => e.type === "pre")).toHaveLength(0);
  });

  it("a failed call says why, in the danger colour", () => {
    const el = ToolCard({ card: bashCard({ state: { kind: "failed", message: "exit status 2" } }) });
    const [line] = collect(el, (e) => e.type === "p" && typeof e.props.className === "string" && (e.props.className as string).includes("text-danger"));
    expect(textOf(line?.children as ReactNode)).toBe("exit status 2");
  });

  it("a skipped call says it was skipped, why, and what the harness said", () => {
    const el = ToolCard({ card: bashCard({ approval: "deny", state: { kind: "skipped", reason: "denied", message: "the person said no" } }) });
    expect(textOf(el)).toContain("Declined");
    expect(textOf(el)).toContain("the person said no");
  });
});

describe("the status in the header: icon, then duration", () => {
  it("running shows a spinner and nothing else", () => {
    const el = ToolCard({ card: bashCard({ durationMs: null }) });
    expect(hasType(el, IconSpinner)).toBe(true);
    expect(hasType(el, IconCheck)).toBe(false);
    expect(hasType(el, IconWarning)).toBe(false);
  });

  it("ok shows a check and the duration", () => {
    const el = ToolCard({ card: bashCard({ state: { kind: "ok", preview: [] }, exitCode: 0, durationMs: 141_000 }) });
    expect(hasType(el, IconCheck)).toBe(true);
    expect(hasType(el, IconSpinner)).toBe(false);
    expect(textOf(el)).toContain("2m21s");
  });

  it("failed shows a warning and the duration", () => {
    const el = ToolCard({ card: bashCard({ state: { kind: "failed", message: "boom" }, durationMs: 1500 }) });
    expect(hasType(el, IconWarning)).toBe(true);
    expect(textOf(el)).toContain("1s");
  });

  it("skipped shows no status icon and no duration: it never ran", () => {
    const el = ToolCard({ card: bashCard({ state: { kind: "skipped", reason: "denied", message: "no" }, durationMs: 3 }) });
    expect(hasType(el, IconCheck) || hasType(el, IconWarning) || hasType(el, IconSpinner)).toBe(false);
    expect(textOf(el)).not.toContain("3ms");
  });

  it("never invents a figure: a null duration and a null exit code render nothing", () => {
    const el = ToolCard({ card: bashCard({ state: { kind: "ok", preview: [] }, durationMs: null, exitCode: null }) });
    expect(textOf(el)).not.toMatch(/\dms|\ds\b|exit/);
    expect(hasType(el, IconCheck)).toBe(false);
    expect(textOf(el)).toContain("Status unavailable");
  });

  it.each([1, 7])("never shows a green check for exit %i", (exitCode) => {
    const el = ToolCard({ card: bashCard({ state: { kind: "failed", message: "details" },
      exitCode, process: { kind: "exited", code: exitCode }, durationMs: 83, approvalMs: 15000 }) });
    expect(textOf(el)).toContain(`Exit ${exitCode} · 83ms run · 15s approval`);
    expect(hasType(el, IconCheck)).toBe(false);
    expect(hasType(el, IconWarning)).toBe(true);
  });

  it("shows the approval state with no spinner or running duration", () => {
    const el = ToolCard({ card: bashCard({ waitingApproval: true }) });
    expect(textOf(el)).toContain("Waiting for approval");
    expect(hasType(el, IconSpinner)).toBe(false);
    expect(textOf(el)).not.toContain("running");
  });

  it("names the outcome directly when a tool did not run", () => {
    for (const [reason, label] of [
      ["denied", "Blocked"], ["aborted", "Interrupted"], ["steered_away", "Interrupted"],
      ["approval_timeout", "Approval timed out"], ["truncated_batch", "Unavailable"],
    ] as const) {
      const card = bashCard({ state: { kind: "skipped", reason, message: "detail" } });
      expect(textOf(ToolCard({ card }))).toContain(label);
    }
  });

  it("the state is also a word for a screen reader, since an icon has no name", () => {
    for (const [state, word] of [
      [{ kind: "running" }, "running"],
      [{ kind: "ok", preview: [] }, "ok"],
      [{ kind: "failed", message: "m" }, "failed"],

    ] as const) {
      const srOnly = collect(ToolCard({ card: bashCard({ state, exitCode: state.kind === "ok" ? 0 : null }) }), (e) => typeof e.props.className === "string" && (e.props.className as string).includes("sr-only"));
      expect(textOf(srOnly[0]?.children as ReactNode), state.kind).toBe(word);
    }
  });
});

describe("the honesty labels survive the restyle (spec §7.3)", () => {
  it("a bidi override in any field is shown as a ⟨U+202E⟩ marker with ONE escape notice for the whole card", () => {
    const el = ToolCard({ card: bashCard({ name: "ba‮sh", summary: "echo ‮gpj.exe", state: { kind: "ok", preview: ["out‮put"] } }) });
    const text = textOf(el);
    expect(text).toContain("⟨U+202E⟩");
    expect(text).not.toContain("‮");
    const notes = collect(el, (e) => e.props["data-sanitize-flag"] === "escaped");
    expect(notes).toHaveLength(1);
    expect(textOf(notes[0]?.children as ReactNode)).toContain("bidirectional-text controls");
  });

  it("a zero-width character is escaped and named in that same notice", () => {
    const el = ToolCard({ card: bashCard({ summary: "cu​rl" }) });
    expect(textOf(el)).toContain("⟨U+200B⟩");
    const notes = collect(el, (e) => e.props["data-sanitize-flag"] === "escaped");
    expect(notes).toHaveLength(1);
    expect(textOf(notes[0]?.children as ReactNode)).toContain("zero-width characters");
  });

  it.each(["docs/résumé.md", "Room — noon", "预约時間"])("displays completed text %s without an approval warning", (summary) => {
    const el = ToolCard({ card: baseCard({ name: "read", summary }) });
    expect(textOf(el)).toContain(summary);
    expect(findByAttr(el, "data-sanitize-flag")).toBeUndefined();
  });

  it("plain ASCII carries no notice at all", () => {
    const el = ToolCard({ card: bashCard() });
    expect(findByAttr(el, "data-sanitize-flag")).toBeUndefined();
  });
});

describe("the task card's compact shape (subagents.md §10.1)", () => {
  const withChild = (overrides: Partial<ToolCardModel["child"] & object> = {}): ToolCardModel =>
    baseCard({ child: { session: "s-child-0123456789abcdef" as SessionId, description: "audit the repo for dead code", status: "running", ...overrides } });

  it("is a bordered card, not a filled one, holding the robot icon, the description and a status word", () => {
    const el = ToolCard({ card: withChild(), onWatch: () => {} });
    const className = ((el as { props: Record<string, unknown> }).props.className as string).split(" ");
    for (const wanted of ["rounded-card", "border", "border-rule", "px-3", "py-2"]) {
      expect(className, wanted).toContain(wanted);
    }
    expect(className).not.toContain("bg-surface-card");
    expect(hasType(el, IconAgents)).toBe(true);
    const props = (el as { props: Record<string, unknown> }).props;
    expect(props["data-chat-kind"]).toBe("tool");
    expect(props["data-tool-name"]).toBe("task");
    expect(textOf(el)).toContain("audit the repo for dead code");
    expect(textOf(el)).toContain("running");
  });

  it.each([
    ["running", "running"],
    ["completed", "completed"],
    ["failed", "failed"],
    ["aborted", "aborted"],
  ] as const)("a %s child shows the status word '%s'", (status, word) => {
    const text = textOf(ToolCard({ card: withChild({ status }), onWatch: () => {} }));
    expect(text).toContain(word);
  });

  it("a background child does not say it twice: the button's own label already names it", () => {
    const el = ToolCard({ card: withChild({ status: "background" }), onWatch: () => {} });
    expect(textOf(el).match(/background/g)).toHaveLength(1);
    expect(textOf(el)).toContain("running in background — watch");
  });

  it("before ChildSpawned the row shows the call's own args summary and says it is starting; there is no child row yet", () => {
    const el = ToolCard({ card: baseCard({ summary: '{"description":"audit"}' }) });
    expect(textOf(el)).toContain('{"description":"audit"}');
    expect(textOf(el)).toContain("starting");
    expect(findByAttr(el, "data-tool-child")).toBeUndefined();
  });

  it("a task call with no summary and no child still reads as something", () => {
    expect(textOf(ToolCard({ card: baseCard({ summary: "" }) }))).toContain("delegated task");
  });

  it("the child's description is sanitized like every other model-written string on the card", () => {
    const el = ToolCard({ card: withChild({ description: "audit ‮gpj.exe" }), onWatch: () => {} });
    expect(textOf(el)).toContain("⟨U+202E⟩");
    expect(textOf(el)).not.toContain("‮");
    expect(collect(el, (e) => e.props["data-sanitize-flag"] === "escaped")).toHaveLength(1);
  });

  it("a settled task folds the child's result into a <details> (closed by default) instead of an always-open block", () => {
    const card = baseCard({ state: { kind: "ok", preview: ["[child session s-child-0123456789abcdef — completed. …]", "", "the answer"] }, child: { session: "s-child-0123456789abcdef" as SessionId, description: "d", status: "completed" } });
    const el = ToolCard({ card, onWatch: () => {} });
    const [details] = collect(el, (e) => e.type === "details");
    expect(details).toBeDefined();
    expect(details?.open).toBeUndefined(); // closed by default
    expect(textOf(details?.children as ReactNode)).toContain("the answer");
    // the result text is IN the card either way, which is what the e2e suite's `toContainText` reads
    expect(textOf(el)).toContain("the answer");
  });

  it("a failed task call says why, always visible, in the danger colour; there is nothing to fold", () => {
    const el = ToolCard({ card: baseCard({ state: { kind: "failed", message: "cannot spawn a subagent: depth 1 would exceed the configured max_depth 0" } }) });
    expect(collect(el, (e) => e.type === "details")).toHaveLength(0);
    const [line] = collect(el, (e) => e.type === "p" && typeof e.props.className === "string" && (e.props.className as string).includes("text-danger"));
    expect(textOf(line?.children as ReactNode)).toContain("cannot spawn a subagent");
  });
});

describe("ToolCard's child row (subagents.md §10.1 items 1-3)", () => {
  it("renders no child row at all when card.child is null (an ordinary tool card, unchanged)", () => {
    const el = ToolCard({ card: baseCard() });
    expect(findByAttr(el, "data-tool-child")).toBeUndefined();
  });

  it("renders the description, the shortened child session id, and the running status", () => {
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
    expect(textOf(row?.children as ReactNode)).toContain("running");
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
      expect(textOf(button?.children as ReactNode)).toBe("watch");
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
