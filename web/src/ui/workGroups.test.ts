// `workGroups.ts`: how consecutive tool calls collapse into one work row, what the row says, when
// it opens by itself, and when the muted "Thinking…" line shows. Pure functions, tested directly --
// no DOM, no renderer (Global Constraint 13, `vitest.config.ts`'s `environment: "node"` ruling).
import { describe, expect, it } from "vitest";

import type { ChatItem, ToolCard } from "../runtime/store";
import type { HookHandlerId } from "../wire/generated/HookHandlerId";
import type { Seq } from "../wire/generated/Seq";
import type { SessionId } from "../wire/generated/SessionId";
import type { StepId } from "../wire/generated/StepId";
import type { ToolCallId } from "../wire/generated/ToolCallId";
import type { TurnId } from "../wire/generated/TurnId";
import {
  autoOpen,
  failedSuffix,
  groupWork,
  isTaskCard,
  resolveOpen,
  showThinkingIndicator,
  workLabel,
  workState,
} from "./workGroups";
import type { ToolItem, WorkState } from "./workGroups";

let nextCall = 0;

/** A tool row. Every call gets its own id, as a real log gives each call. */
function tool(name: string, state: ToolCard["state"] = { kind: "ok", preview: [] }, overrides: Partial<ToolCard> = {}, seq?: number): ToolItem {
  nextCall += 1;
  return {
    kind: "tool",
    seq: seq as Seq | undefined,
    card: {
      call: `call-${nextCall}` as ToolCallId,
      name,
      summary: "",
      state,
      index: nextCall,
      durationMs: null,
      exitCode: null,
      child: null,
      ranUnaskedInAuto: false,
      ...overrides,
    },
  };
}

const running = { kind: "running" } as const;
const failed = { kind: "failed", message: "boom" } as const;
const skipped = { kind: "skipped", reason: "denied", message: "no" } as const;

function taskWithChild(): ToolItem {
  return tool("task", running, { child: { session: "child-1" as SessionId, description: "audit", status: "running" } });
}

const assistant: ChatItem = { kind: "assistant", thinking: "", text: "done", images: [] };
const user: ChatItem = { kind: "user", text: "go", echo: "confirmed", images: [] };
const step = { turn: 0 as TurnId, step: 0 } satisfies StepId;

describe("groupWork -- runs of consecutive tool calls", () => {
  it("is empty for an empty transcript, and passes lone non-tool items through untouched", () => {
    expect(groupWork([])).toEqual([]);
    expect(groupWork([user, assistant])).toEqual([
      { kind: "item", item: user },
      { kind: "item", item: assistant },
    ]);
  });

  it("collapses consecutive tool calls into ONE group, in order, with the first call's id", () => {
    const a = tool("read");
    const b = tool("bash");
    const c = tool("edit");
    const units = groupWork([a, b, c]);
    expect(units).toEqual([{ kind: "work", id: a.card.call, items: [a, b, c] }]);
  });

  it("a run of length 1 is still a group, so the transcript looks the same for one call or ten", () => {
    const only = tool("bash");
    expect(groupWork([user, only, assistant])).toEqual([
      { kind: "item", item: user },
      { kind: "work", id: only.card.call, items: [only] },
      { kind: "item", item: assistant },
    ]);
  });

  it("a message between two tool calls splits them into two groups", () => {
    const a = tool("read");
    const b = tool("bash");
    const units = groupWork([a, assistant, b]);
    expect(units.map((u) => u.kind)).toEqual(["work", "item", "work"]);
  });

  it.each<[string, ChatItem]>([
    ["workspace_snapshotted", { kind: "workspace_snapshotted", turn: 0 as TurnId, status: { status: "no_repository" }, files: [], truncated: false, omitted_files: 0, added: 0, removed: 0 }],
    ["hook_settled", { kind: "hook_settled", handler: "user:PreToolUse:0:0" as HookHandlerId, outcome: { outcome: "exited", code: 0 }, decision: "no_opinion", reason: "" }],
    ["a skill note", { kind: "origin_note", origin: "skill", text: "<skill name=\"x\"></skill>", images: [] }],
    ["a turn note", { kind: "turn_note", turn: 0 as TurnId, reason: "completed" }],
    ["a notice", { kind: "notice", text: "hello" }],
    ["a compaction row", { kind: "compacted", cause: { cause: "pruning", nodes_pruned: 1 }, strategy: "prune" }],
    ["a permission-mode row", { kind: "permission_mode_changed", from: "ask", to: "plan", pending: false }],
  ])("%s ends a run and is never grouped", (_label, between) => {
    const a = tool("read");
    const b = tool("bash");
    expect(groupWork([a, between, b])).toEqual([
      { kind: "work", id: a.card.call, items: [a] },
      { kind: "item", item: between },
      { kind: "work", id: b.card.call, items: [b] },
    ]);
  });

  it("a task (subagent) card is never grouped and ends the run on both sides", () => {
    const before = tool("read");
    const task = taskWithChild();
    const after = tool("bash");
    expect(groupWork([before, task, after])).toEqual([
      { kind: "work", id: before.card.call, items: [before] },
      { kind: "item", item: task },
      { kind: "work", id: after.card.call, items: [after] },
    ]);
  });

  it("a `task` call that never spawned a child (child still null) is a task card too, so it does not jump into a group when its child arrives", () => {
    const task = tool("task", running);
    expect(task.card.child).toBeNull();
    expect(isTaskCard(task.card)).toBe(true);
    expect(groupWork([task])).toEqual([{ kind: "item", item: task }]);
  });

  it("a card that carries a child is a task card whatever its name says", () => {
    const odd = tool("not-task", running, { child: { session: "c" as SessionId, description: "d", status: "background" } });
    expect(isTaskCard(odd.card)).toBe(true);
    expect(groupWork([odd])).toEqual([{ kind: "item", item: odd }]);
    expect(isTaskCard(tool("bash").card)).toBe(false);
  });

  it("group ids are unique even when the calls share one `seq` (every call of one AssistantMessage does)", () => {
    // `[bash, task, bash]` declared together are projected from ONE event, so all three carry the
    // same seq; an id taken from `seq` would give both runs the same key.
    const first = tool("bash", running, {}, 7);
    const task = tool("task", running, {}, 7);
    const second = tool("bash", running, {}, 7);
    const ids = groupWork([first, task, second]).flatMap((u) => (u.kind === "work" ? [u.id] : []));
    expect(ids).toHaveLength(2);
    expect(new Set(ids).size).toBe(2);
  });

  it("a group keeps its id while it grows at the tail, which is what keeps its open state attached to it", () => {
    const a = tool("read");
    const b = tool("bash");
    const c = tool("grep");
    const [before] = groupWork([user, a, b]).filter((u) => u.kind === "work");
    const [after] = groupWork([user, a, b, c]).filter((u) => u.kind === "work");
    expect(before?.kind === "work" && after?.kind === "work" && before.id === after.id).toBe(true);
  });

  it("does not mutate its input", () => {
    const items: ChatItem[] = [tool("read"), assistant, tool("bash")];
    const copy = [...items];
    groupWork(items);
    expect(items).toEqual(copy);
  });

  it("leaves a streaming reply between calls as its own item", () => {
    const a = tool("read");
    const streaming: ChatItem = { kind: "streaming", step, thinking: "", text: "so" };
    const units = groupWork([a, streaming]);
    expect(units.map((u) => u.kind)).toEqual(["work", "item"]);
  });
});

describe("workLabel -- one verb phrase per kind of work, in order of first appearance", () => {
  const label = (...names: string[]): string => workLabel(names.map((name) => tool(name)));

  it("read: 'Read a file' for one call, 'Read files' for several", () => {
    expect(label("read")).toBe("Read a file");
    expect(label("read", "read")).toBe("Read files");
  });

  it("write and edit count together: 'Edited a file' / 'Edited files'", () => {
    expect(label("write")).toBe("Edited a file");
    expect(label("edit")).toBe("Edited a file");
    expect(label("write", "edit")).toBe("Edited files");
  });

  it("bash: 'Ran a command' / 'Ran commands'", () => {
    expect(label("bash")).toBe("Ran a command");
    expect(label("bash", "bash", "bash")).toBe("Ran commands");
  });

  it("keeps incomplete search results visible on a collapsed group", () => {
    const partial = tool("glob", { kind: "ok", preview: ["a", "b", "c"], partialSearch: true });
    expect(workLabel([partial, tool("grep")])).toBe("Searched · some paths were unreadable");
  });

  it("grep and glob are both 'Searched', alone or together", () => {
    expect(label("grep")).toBe("Searched");
    expect(label("glob")).toBe("Searched");
    expect(label("grep", "glob", "grep")).toBe("Searched");
  });

  it("todo and memory have one phrase each, whatever the count", () => {
    expect(label("todo")).toBe("Updated the plan");
    expect(label("todo", "todo")).toBe("Updated the plan");
    expect(label("memory")).toBe("Updated memory");
    expect(label("memory", "memory")).toBe("Updated memory");
  });

  it("mcp_search and mcp_call count together: 'Used an MCP tool' / 'Used MCP tools'", () => {
    expect(label("mcp_search")).toBe("Used an MCP tool");
    expect(label("mcp_call")).toBe("Used an MCP tool");
    expect(label("mcp_search", "mcp_call")).toBe("Used MCP tools");
  });

  it("webfetch: 'Fetched a page' for one call, 'Fetched pages' for several", () => {
    expect(label("webfetch")).toBe("Fetched a page");
    expect(label("webfetch", "webfetch")).toBe("Fetched pages");
    expect(label("webfetch", "webfetch", "webfetch")).toBe("Fetched pages");
  });

  // docs/design/websearch.md: `websearch` has its OWN bucket, not `webfetch`'s -- a run that
  // searched and then fetched says both, and a search is not "a page".
  it("websearch: 'Searched the web' for one call, 'Ran web searches' for several", () => {
    expect(label("websearch")).toBe("Searched the web");
    expect(label("websearch", "websearch")).toBe("Ran web searches");
    expect(label("websearch", "websearch", "websearch")).toBe("Ran web searches");
  });

  it("websearch is its own bucket: beside webfetch (either order) both phrases show, and neither counts the other", () => {
    expect(label("websearch", "webfetch")).toBe("Searched the web, Fetched a page");
    expect(label("webfetch", "websearch")).toBe("Fetched a page, Searched the web");
    expect(label("websearch", "webfetch", "websearch", "webfetch")).toBe("Ran web searches, Fetched pages");
    expect(label("webfetch", "webfetch", "websearch")).toBe("Fetched pages, Searched the web");
  });

  it("websearch is not 'Searched' either: grep and glob keep their own bucket", () => {
    expect(label("websearch", "grep")).toBe("Searched the web, Searched");
    expect(label("grep", "websearch", "glob")).toBe("Searched, Searched the web");
  });

  // The ask_user spec (2026-10-06): the tool card itself stays generic, but its collapsed row has
  // a verb of its own instead of "Used ask_user".
  it("ask_user: 'Asked you a question' for one call, 'Asked you questions' for several", () => {
    expect(label("ask_user")).toBe("Asked you a question");
    expect(label("ask_user", "ask_user")).toBe("Asked you questions");
    expect(label("ask_user", "ask_user", "ask_user")).toBe("Asked you questions");
  });

  it("ask_user is its own bucket: beside other work it keeps first-appearance order and counts alone", () => {
    expect(label("read", "ask_user")).toBe("Read a file, Asked you a question");
    expect(label("ask_user", "bash", "ask_user")).toBe("Asked you questions, Ran a command");
  });

  it("any other tool is 'Used <name>' for one call and 'Used tools' once there are several", () => {
    expect(label("frobnicate")).toBe("Used frobnicate");
    expect(label("frobnicate", "frobnicate")).toBe("Used tools");
    expect(label("frobnicate", "other")).toBe("Used tools");
  });

  it("a model-chosen name that is an Object property is still just an unknown tool", () => {
    expect(label("constructor")).toBe("Used constructor");
    expect(label("__proto__")).toBe("Used __proto__");
    expect(label("toString", "hasOwnProperty")).toBe("Used tools");
  });

  it("keeps first-appearance order and joins with ', '", () => {
    expect(label("read", "read", "bash", "bash")).toBe("Read files, Ran commands");
    expect(label("bash", "read", "bash")).toBe("Ran commands, Read a file");
    expect(label("read", "bash", "grep", "write")).toBe("Read a file, Ran a command, Searched, Edited a file");
  });

  it("webfetch beside bash keeps first-appearance order, whichever came first", () => {
    expect(label("webfetch", "bash")).toBe("Fetched a page, Ran a command");
    expect(label("bash", "webfetch")).toBe("Ran a command, Fetched a page");
    expect(label("bash", "webfetch", "bash", "webfetch")).toBe("Ran commands, Fetched pages");
    expect(label("webfetch", "read", "webfetch", "bash")).toBe("Fetched pages, Read a file, Ran a command");
  });

  it("is the screenshot's own wording for a mixed run", () => {
    expect(label("read", "read", "bash")).toBe("Read files, Ran a command");
  });

  it("says the past tense when it is not told otherwise, and when told the group is not running", () => {
    const items = [tool("read"), tool("bash")];
    expect(workLabel(items)).toBe("Read a file, Ran a command");
    expect(workLabel(items, { running: false })).toBe("Read a file, Ran a command");
  });
});

// The polish pass (2026-10-01): a group that is still running must not read as finished. The tense
// belongs to the whole group -- any member running puts every phrase in the present participle --
// and a settled group keeps the past tense it always had.
describe("workLabel -- present participle while the group runs", () => {
  const present = (...names: string[]): string => workLabel(names.map((name) => tool(name, running)), { running: true });
  const past = (...names: string[]): string => workLabel(names.map((name) => tool(name)), { running: false });

  it("read: 'Reading a file' for one call, 'Reading files' for several", () => {
    expect(present("read")).toBe("Reading a file");
    expect(present("read", "read")).toBe("Reading files");
  });

  it("write and edit count together: 'Editing a file' / 'Editing files'", () => {
    expect(present("write")).toBe("Editing a file");
    expect(present("edit")).toBe("Editing a file");
    expect(present("write", "edit")).toBe("Editing files");
  });

  it("bash: 'Running a command' / 'Running commands'", () => {
    expect(present("bash")).toBe("Running a command");
    expect(present("bash", "bash", "bash")).toBe("Running commands");
  });

  it("grep and glob are both 'Searching', alone or together", () => {
    expect(present("grep")).toBe("Searching");
    expect(present("glob")).toBe("Searching");
    expect(present("grep", "glob", "grep")).toBe("Searching");
  });

  it("todo and memory have one phrase each, whatever the count: 'Updating the plan', 'Updating memory'", () => {
    expect(present("todo")).toBe("Updating the plan");
    expect(present("todo", "todo")).toBe("Updating the plan");
    expect(present("memory")).toBe("Updating memory");
    expect(present("memory", "memory")).toBe("Updating memory");
  });

  it("mcp_search and mcp_call count together: 'Using an MCP tool' / 'Using MCP tools'", () => {
    expect(present("mcp_search")).toBe("Using an MCP tool");
    expect(present("mcp_call")).toBe("Using an MCP tool");
    expect(present("mcp_search", "mcp_call")).toBe("Using MCP tools");
  });

  it("webfetch: 'Fetching a page' for one call, 'Fetching pages' for several", () => {
    expect(present("webfetch")).toBe("Fetching a page");
    expect(present("webfetch", "webfetch")).toBe("Fetching pages");
    expect(present("webfetch", "webfetch", "webfetch")).toBe("Fetching pages");
  });

  it("websearch: 'Searching the web' for one call, 'Running web searches' for several", () => {
    expect(present("websearch")).toBe("Searching the web");
    expect(present("websearch", "websearch")).toBe("Running web searches");
    expect(present("websearch", "websearch", "websearch")).toBe("Running web searches");
  });

  it("websearch beside webfetch keeps first-appearance order in the present participle too", () => {
    expect(present("websearch", "webfetch")).toBe("Searching the web, Fetching a page");
    expect(present("webfetch", "websearch")).toBe("Fetching a page, Searching the web");
    expect(present("webfetch", "websearch", "webfetch", "websearch")).toBe("Fetching pages, Running web searches");
  });

  it("ask_user: 'Asking you a question' for one call, 'Asking you questions' for several -- the tense it wears while the person has not answered", () => {
    expect(present("ask_user")).toBe("Asking you a question");
    expect(present("ask_user", "ask_user")).toBe("Asking you questions");
    expect(present("read", "ask_user")).toBe("Reading a file, Asking you a question");
  });

  it("any other tool is 'Using <name>' for one call and 'Using tools' once there are several", () => {
    expect(present("frobnicate")).toBe("Using frobnicate");
    expect(present("frobnicate", "frobnicate")).toBe("Using tools");
    expect(present("frobnicate", "other")).toBe("Using tools");
  });

  it("a model-chosen name that is an Object property is still just an unknown tool", () => {
    expect(present("constructor")).toBe("Using constructor");
    expect(present("__proto__")).toBe("Using __proto__");
    expect(present("toString", "hasOwnProperty")).toBe("Using tools");
  });

  it("keeps first-appearance order and joins with ', ', exactly as the past tense does", () => {
    expect(present("read", "read", "bash", "bash")).toBe("Reading files, Running commands");
    expect(present("bash", "read", "bash")).toBe("Running commands, Reading a file");
    expect(present("read", "bash", "grep", "write")).toBe("Reading a file, Running a command, Searching, Editing a file");
  });

  it("webfetch beside bash keeps first-appearance order in the present participle too", () => {
    expect(present("webfetch", "bash")).toBe("Fetching a page, Running a command");
    expect(present("bash", "webfetch")).toBe("Running a command, Fetching a page");
    expect(present("bash", "webfetch", "bash", "webfetch")).toBe("Running commands, Fetching pages");
  });

  it("every phrase differs from its past form -- no bucket is left in the old tense by accident", () => {
    for (const name of ["read", "write", "edit", "bash", "grep", "glob", "todo", "memory", "mcp_search", "mcp_call", "webfetch", "websearch", "frobnicate"]) {
      expect(present(name), name).not.toBe(past(name));
      expect(present(name, name), name).not.toBe(past(name, name));
    }
  });

  it("the tense belongs to the GROUP: one running member puts every phrase, settled ones included, in the present participle", () => {
    const items = [tool("read"), tool("read"), tool("bash", running)];
    expect(workLabel(items, { running: workState(items).running })).toBe("Reading files, Running a command");
  });

  it("settles into the past tense the moment the last running call finishes", () => {
    const read = tool("read");
    const before = [read, tool("bash", running)];
    const after = [read, tool("bash")];
    expect(workLabel(before, { running: workState(before).running })).toBe("Reading a file, Running a command");
    expect(workLabel(after, { running: workState(after).running })).toBe("Read a file, Ran a command");
  });

  it("a failed or skipped call alone does not keep the group in the present: only a RUNNING one does", () => {
    const items = [tool("bash", failed), tool("bash", skipped)];
    expect(workLabel(items, { running: workState(items).running })).toBe("Ran commands");
  });
});

describe("workState and autoOpen -- when a group opens by itself", () => {
  const state = (...states: ToolCard["state"][]): WorkState => workState(states.map((s) => tool("bash", s)));

  it("counts running, failed and skipped from each card's own state.kind", () => {
    expect(state({ kind: "ok", preview: [] }, { kind: "ok", preview: [] })).toEqual({ running: false, failed: 0, skipped: 0 });
    expect(state(running, { kind: "ok", preview: [] })).toEqual({ running: true, failed: 0, skipped: 0 });
    expect(state(failed, failed, skipped, running)).toEqual({ running: true, failed: 2, skipped: 1 });
  });

  it("a card waiting on an approval is `running` -- the projection has no other state for it -- so it opens the group", () => {
    expect(autoOpen(state(running))).toBe(true);
  });

  it("opens while running, failed or skipped; stays closed when every call succeeded", () => {
    expect(autoOpen(state(running))).toBe(true);
    expect(autoOpen(state(failed))).toBe(true);
    expect(autoOpen(state(skipped))).toBe(true);
    expect(autoOpen(state({ kind: "ok", preview: ["x"] }, { kind: "ok", preview: [] }))).toBe(false);
    expect(autoOpen(workState([]))).toBe(false);
  });

  it("closes again by itself when the last running call settles ok", () => {
    expect(autoOpen(state(running, { kind: "ok", preview: [] }))).toBe(true);
    expect(autoOpen(state({ kind: "ok", preview: [] }, { kind: "ok", preview: [] }))).toBe(false);
  });
});

describe("resolveOpen -- the automatic rule until the person toggles, then their choice", () => {
  const open = workState([tool("bash", running)]);
  const closed = workState([tool("bash")]);

  it("follows autoOpen until the person has toggled (null)", () => {
    expect(resolveOpen(null, open)).toBe(true);
    expect(resolveOpen(null, closed)).toBe(false);
  });

  it("the person's choice wins, in both directions, whatever the automatic rule says", () => {
    expect(resolveOpen(false, open)).toBe(false);
    expect(resolveOpen(true, closed)).toBe(true);
    expect(resolveOpen(true, open)).toBe(true);
    expect(resolveOpen(false, closed)).toBe(false);
  });
});

describe("failedSuffix -- the header's ' · N failed'", () => {
  it("is empty when nothing failed, and names the count otherwise", () => {
    expect(failedSuffix(0)).toBe("");
    expect(failedSuffix(1)).toBe(" · 1 failed");
    expect(failedSuffix(3)).toBe(" · 3 failed");
  });
});

describe("showThinkingIndicator -- the muted 'Thinking…' line", () => {
  const streaming = (thinking: string, text: string): ChatItem => ({ kind: "streaming", step, thinking, text });

  it("never shows while no turn is running", () => {
    expect(showThinkingIndicator([user, tool("bash")], false)).toBe(false);
    expect(showThinkingIndicator([], false)).toBe(false);
  });

  it("shows for a running turn with nothing on screen yet", () => {
    expect(showThinkingIndicator([], true)).toBe(true);
  });

  it("does not show while reply text is streaming, or while a thought is -- each says so itself", () => {
    expect(showThinkingIndicator([user, streaming("", "so far")], true)).toBe(false);
    expect(showThinkingIndicator([user, streaming("mulling", "")], true)).toBe(false);
    expect(showThinkingIndicator([user, streaming("mulling", "and answering")], true)).toBe(false);
  });

  it("shows for an empty streaming placeholder: nothing on screen says the turn is working", () => {
    expect(showThinkingIndicator([user, streaming("", "")], true)).toBe(true);
  });

  it("does not show while a tool call is running", () => {
    expect(showThinkingIndicator([user, tool("bash", running)], true)).toBe(false);
  });

  it("shows once the tool calls have all settled -- the gap before the next model request", () => {
    expect(showThinkingIndicator([user, tool("bash")], true)).toBe(true);
    expect(showThinkingIndicator([user, tool("bash", failed)], true)).toBe(true);
    expect(showThinkingIndicator([user, tool("bash", skipped)], true)).toBe(true);
  });

  it("does not stack a vaguer spinner under the compaction row, which already says what is happening", () => {
    expect(showThinkingIndicator([user, { kind: "compacting" }], true)).toBe(false);
  });

  it("shows after a pending user echo, a finished message, or a notice", () => {
    expect(showThinkingIndicator([{ kind: "user", text: "hi", echo: "pending", images: [] }], true)).toBe(true);
    expect(showThinkingIndicator([user, assistant], true)).toBe(true);
    expect(showThinkingIndicator([user, { kind: "notice", text: "n" }], true)).toBe(true);
  });

  it("only the NEWEST item decides", () => {
    expect(showThinkingIndicator([tool("bash", running), assistant], true)).toBe(true);
    expect(showThinkingIndicator([assistant, tool("bash", running)], true)).toBe(false);
  });
});
