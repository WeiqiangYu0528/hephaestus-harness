// `ui/BenchPanel.tsx`'s markup (docs/plans/ui-mac-native-plan.md, T7): the hidden right-hand
// inspector -- a 44px title row over five sections -- rendered with `react-dom/server`'s
// `renderToStaticMarkup`, a real renderer that needs no DOM (Global Constraint 13 bans jsdom;
// `ui/Composer.test.ts` and `ui/App.test.ts` use the same pattern), with `createElement` because
// this file is `.ts`. `bench/selectors.test.ts` pins the FIGURES the sections read; this file pins
// what the component does with them: the hooks the e2e suite and a stylesheet key off
// (`data-bench`, `data-bench-panel`, `data-bench-skill`/`-mcp`/`-child`/`-watch`), the look the T7
// brief specifies, and Constraint 20 -- repository-, server- and model-authored text is sanitized
// at this render surface.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import type { McpFingerprint } from "../../wire/generated/McpFingerprint";
import type { McpStatus } from "../../wire/generated/McpStatus";
import type { ObjectId } from "../../wire/generated/ObjectId";
import type { SessionId } from "../../wire/generated/SessionId";
import type { TurnId } from "../../wire/generated/TurnId";
import type { TodoItem } from "../../wire/generated/TodoItem";
import type { VcsStatus } from "../../wire/generated/VcsStatus";
import { BenchPanel } from "../BenchPanel";
import type { BenchProps } from "../BenchPanel";
import type { BenchChildRow, BenchChanges, BenchMcpRow, BenchSkills } from "./selectors";

const EMPTY: BenchProps = {
  todos: null,
  changes: null,
  skills: { kind: "none" },
  mcp: [],
  childSessions: [],
  diffContext: { diffFor: () => undefined, onFetchDiff: () => undefined },
  onWatchChild: () => undefined,
};

function renderBench(over: Partial<BenchProps> = {}): string {
  return renderToStaticMarkup(createElement(BenchPanel, { ...EMPTY, ...over }));
}

const CAPTURED: VcsStatus = {
  status: "captured",
  root: "/repo",
  base: "0".repeat(40) as ObjectId,
  head: "1".repeat(40) as ObjectId,
};

function snapshot(added: number, removed: number): BenchChanges {
  return {
    kind: "workspace_snapshotted",
    turn: 1 as TurnId,
    status: CAPTURED,
    files: [{ path: "src/lib.rs", previous_path: null, status: "modified", added, removed }],
    truncated: false,
    omitted_files: 0,
    added,
    removed,
  };
}

const BIDI = "‮";
const MARKER = "⟨U+202E⟩";

function mcpRow(server: string, status: McpStatus, definitionChanged = false): BenchMcpRow {
  return { server, status, definitionChanged };
}

function childRow(session: string, description: string, status: BenchChildRow["status"]): BenchChildRow {
  return { session: session as SessionId, description, status };
}

const READY: McpStatus = { status: "ready", tools: 3, server_name: "db", server_version: "1.0" };
const DOWN: McpStatus = { status: "unreachable", detail: "spawn failed" };
const IDLE: McpStatus = { status: "not_approved", fingerprint: "f0" as McpFingerprint };

const CATALOG: BenchSkills = {
  kind: "catalog",
  listed: [{ name: "code-review", description: "Review a diff", root: 0, path: "/r/code-review", unparsed_keys: [], disallowed_tools_present: false }],
  skipped: [{ name: "broken", root: 0, path: "/r/broken", reason: "no frontmatter" }],
};

describe("BenchPanel -- the container and its title row", () => {
  it("keeps the data-bench hook and the landmark name, and is `flex h-full flex-col bg-surface-page`", () => {
    const aside = renderBench().match(/<aside[^>]*>/)?.[0];
    expect(aside).toBeDefined();
    expect(aside).toContain("data-bench");
    expect(aside).toContain('aria-label="Session bench"');
    for (const token of ["flex", "h-full", "flex-col", "bg-surface-page"]) {
      expect(aside).toContain(token);
    }
  });

  it("draws no border of its own -- the shell's grid cell owns the divider (`ui/App.tsx`), so it is never doubled", () => {
    expect(renderBench().match(/<aside[^>]*>/)?.[0]).not.toMatch(/\bborder/);
  });

  it("opens with a 44px drag-region row holding the word 'Bench' in 13px semibold strong ink, and nothing else", () => {
    const markup = renderBench();
    expect(markup).toMatch(/<div class="drag-region[^"]*h-\[44px\][^"]*"><h2 class="text-\[13px\] font-semibold text-strong">Bench<\/h2><\/div>/);
  });

  it("`titled={false}` drops the title row for a host that already titles the Bench (the narrow-width sheet), keeping every section", () => {
    const markup = renderBench({ titled: false });
    expect(markup).not.toContain("drag-region");
    expect(markup).not.toContain(">Bench<");
    expect([...markup.matchAll(/data-bench-panel="(\w+)"/g)].map((m) => m[1])).toEqual(["plan", "changes", "skills", "mcp", "children"]);
    expect(markup).toContain("data-bench");
    // The host's own header rule sits right above, so the first section's top hairline is dropped
    // (the first child is the Plan section, or the `data-todo-panel` wrapper around it)...
    // (markup HTML-escapes the `&` and `>` of an arbitrary variant, so compare the decoded text)
    const decoded = markup.replace(/&gt;/g, ">").replace(/&amp;/g, "&");
    expect(decoded).toContain("[&>:first-child]:border-t-0");
    expect(decoded).toContain("[&>:first-child>section]:border-t-0");
    // ... and titled -- the default, which `true` also says -- keeps it.
    expect(renderBench({ titled: true })).toBe(renderBench());
    expect(renderBench()).not.toContain("border-t-0");
  });

  it("scrolls the sections beneath the title, so the title never scrolls away", () => {
    const markup = renderBench();
    const titleAt = markup.indexOf("drag-region");
    const scrollAt = markup.indexOf("overflow-y-auto");
    expect(titleAt).toBeGreaterThan(-1);
    expect(scrollAt).toBeGreaterThan(titleAt);
  });
});

describe("BenchPanel -- the five sections", () => {
  it("stacks Plan, Changes, Skills, MCP and Children, in that order, each carrying data-bench-panel", () => {
    const names = [...renderBench().matchAll(/data-bench-panel="(\w+)"/g)].map((m) => m[1]);
    expect(names).toEqual(["plan", "changes", "skills", "mcp", "children"]);
  });

  it("each section sits under a `border-t border-rule` hairline with `px-[14px] py-[10px]` padding", () => {
    const sections = renderBench().match(/<section[^>]*>/g) ?? [];
    expect(sections).toHaveLength(5);
    for (const section of sections) {
      for (const token of ["border-t", "border-rule", "px-[14px]", "py-[10px]"]) {
        expect(section).toContain(token);
      }
    }
  });

  it("each title is 11px semibold muted, in sentence case -- as written, nothing uppercased by the stylesheet", () => {
    const titles = [...renderBench().matchAll(/<h3 class="([^"]*)">([^<]*)<\/h3>/g)];
    expect(titles.map((m) => m[2])).toEqual(["Plan", "Changes", "Skills", "MCP", "Children"]);
    for (const [, className] of titles) {
      for (const token of ["text-[11px]", "font-semibold", "text-muted"]) {
        expect(className).toContain(token);
      }
    }
  });

  it("empty sections keep their wording, in 12px text-faint", () => {
    const markup = renderBench();
    const sentences = [
      "No plan yet — the agent writes one with the todo tool.",
      "No changes yet — each turn reports the files it touched.",
      "No skills listed yet — type / in the composer to list this project",
      "No MCP servers seen yet — each configured server is reported when a tool call reaches one.",
      "No child sessions — the task tool spawns one, and it appears here while it works.",
    ];
    for (const sentence of sentences) {
      expect(markup).toContain(`<p class="text-[12px] leading-[1.5] text-faint">${sentence}`);
    }
  });

  it("carries no retired class name, no uppercase and no letter-spacing, in an empty or a full bench", () => {
    const full = renderBench({
      todos: [{ content: "write it", status: "in_progress" }],
      changes: snapshot(2, 1),
      skills: CATALOG,
      mcp: [mcpRow("db", READY), mcpRow("fs", DOWN, true), mcpRow("net", IDLE)],
      childSessions: [childRow("s-aaaaaaaa", "review", "running"), childRow("s-bbbbbbbb", "lint", "failed")],
    });
    for (const markup of [renderBench(), full]) {
      expect(markup).not.toMatch(/(?:text|bg|border)-(?:heat|steel|bad)\b/);
      expect(markup).not.toMatch(/\buppercase\b/);
      expect(markup).not.toContain("tracking-");
      expect(markup).not.toContain("font-label");
      expect(markup).not.toContain("text-accent");
    }
  });
});

describe("BenchPanel -- Plan and Changes mount their existing panels", () => {
  it("a live todo list replaces the empty sentence with the TodoPanel (data-todo-panel), and its figure rides the section title", () => {
    const todos: TodoItem[] = [
      { content: "one", status: "completed" },
      { content: "two", status: "pending" },
    ];
    const markup = renderBench({ todos });
    expect(markup).toContain("data-todo-panel");
    expect(markup).toContain("1 of 2 done");
    expect(markup).not.toContain("No plan yet");
    expect(markup.match(/data-bench-panel="plan"/g)).toHaveLength(1);
  });

  it("an all-resolved list is not live: the Plan section says so rather than going blank", () => {
    const markup = renderBench({ todos: [{ content: "done", status: "completed" }] });
    expect(markup).not.toContain("data-todo-panel");
    expect(markup).toContain("No plan yet");
  });

  it("a turn snapshot mounts DiffPanel, collapsed, with `+A -B` as the section figure", () => {
    const markup = renderBench({ changes: snapshot(3, 1) });
    expect(markup).toContain('data-chat-kind="workspace_snapshotted"');
    expect(markup).toContain('data-diff-toggle="collapsed"');
    expect(markup).toContain(">+3 -1<");
    expect(markup).not.toContain("No changes yet");
  });
});

describe("BenchPanel -- Skills", () => {
  it("lists the live catalog with data-bench-skill rows, listed and skipped told apart by their words", () => {
    const markup = renderBench({ skills: CATALOG });
    expect(markup).toMatch(/<li[^>]*data-bench-skill="listed"[^>]*>/);
    expect(markup).toMatch(/<li[^>]*data-bench-skill="skipped"[^>]*>/);
    expect(markup).toContain(">code-review<");
    expect(markup).toContain(">Review a diff<");
    expect(markup).toContain("skipped — no frontmatter");
    expect(markup).toContain(">1 listed · 1 skipped<");
  });

  it("skill names, descriptions and skip reasons are repository-authored: they cross the sanitizer (Constraint 20)", () => {
    const hostile: BenchSkills = {
      kind: "catalog",
      listed: [{ name: `evil${BIDI}name`, description: `desc${BIDI}ription`, root: 0, path: "/r/a", unparsed_keys: [], disallowed_tools_present: false }],
      skipped: [{ name: "b", root: 0, path: "/r/b", reason: `why${BIDI}not` }],
    };
    const markup = renderBench({ skills: hostile });
    expect(markup).not.toContain(BIDI);
    expect(markup.split(MARKER).length - 1).toBe(3);
  });

  it("a skipped skill is not faded with opacity (it would drop muted ink under the contrast floor)", () => {
    expect(renderBench({ skills: CATALOG })).not.toContain("opacity-");
  });
});

describe("BenchPanel -- MCP", () => {
  it("one data-bench-mcp row per server, keyed by health: ready, down, idle", () => {
    const markup = renderBench({ mcp: [mcpRow("db", READY), mcpRow("fs", DOWN), mcpRow("net", IDLE)] });
    expect([...markup.matchAll(/data-bench-mcp="(\w+)"/g)].map((m) => m[1])).toEqual(["ready", "down", "idle"]);
    expect(markup).toContain(">1/3 ready<");
  });

  it("marks health with icons, not unicode glyphs: a text-good tick, a text-danger cross, a neutral dot for idle", () => {
    const rows = renderBench({ mcp: [mcpRow("db", READY), mcpRow("fs", DOWN), mcpRow("net", IDLE)] }).split("<li").slice(1);
    const [ready, down, idle] = rows as [string, string, string];
    expect(ready).toContain("lucide-check");
    expect(ready).toContain("text-good");
    expect(down).toContain("lucide-x");
    expect(down).toContain("text-danger");
    expect(idle).not.toContain("<svg");
    expect(idle).toContain("rounded-full");
    for (const glyph of ["✓", "✕", "⚠"]) {
      expect(rows.join("")).not.toContain(glyph);
    }
  });

  it("flags a drifted definition with a role=alert in danger ink and the warning icon -- the wording is unchanged", () => {
    const markup = renderBench({ mcp: [mcpRow("fs", READY, true)] });
    expect(markup).toMatch(/<span role="alert" class="[^"]*text-danger[^"]*">/);
    expect(markup).toContain("lucide-triangle-alert");
    expect(markup).toContain("definition changed since it was approved");
    expect(renderBench({ mcp: [mcpRow("fs", READY, false)] })).not.toContain('role="alert"');
  });

  it("server names and status text are config/server-authored: they cross the sanitizer (Constraint 20)", () => {
    const markup = renderBench({ mcp: [mcpRow(`fs${BIDI}evil`, { status: "unreachable", detail: `boom${BIDI}` })] });
    expect(markup).not.toContain(BIDI);
    expect(markup.split(MARKER).length - 1).toBe(2);
  });
});

describe("BenchPanel -- Children", () => {
  it("one data-bench-child row per child with a data-bench-watch 'Watch child' button, and the running figure", () => {
    const markup = renderBench({ childSessions: [childRow("s-aaaaaaaa1", "review", "running"), childRow("s-bbbbbbbb2", "lint", "completed")] });
    expect([...markup.matchAll(/data-bench-child="(\w+)"/g)].map((m) => m[1])).toEqual(["running", "completed"]);
    expect([...markup.matchAll(/<button[^>]*data-bench-watch="(\w+)"[^>]*>Watch child<\/button>/g)].map((m) => m[1])).toEqual(["running", "completed"]);
    expect(markup).toContain(">2 · 1 running<");
  });

  it("each row's label is the description and the id's first eight characters", () => {
    const markup = renderBench({ childSessions: [childRow("s-aaaaaaaa1234", "review the diff", "running")] });
    expect(markup).toContain("review the diff · s-aaaaaa");
    expect(markup).not.toContain("s-aaaaaaaa1234");
  });

  it("a child's description is MODEL-authored (the task call's own argument): it crosses the sanitizer", () => {
    const markup = renderBench({ childSessions: [childRow("s-aaaaaaaa", `review${BIDI}the diff`, "running")] });
    expect(markup).not.toContain(BIDI);
    expect(markup).toContain(`review${MARKER}the diff`);
  });

  it("an empty description falls back to 'delegated task', not a bare id", () => {
    expect(renderBench({ childSessions: [childRow("s-aaaaaaaa", "", "running")] })).toContain("delegated task · s-aaaaaa");
  });

  it("the dot says what the child is doing: running and background pulse in --live, failed is --danger, completed --good, aborted neutral", () => {
    const dot = (status: BenchChildRow["status"]): string =>
      renderBench({ childSessions: [childRow("s-aaaaaaaa", "x", status)] }).match(/<span aria-hidden="true" class="inline-block h-1\.5 w-1\.5[^"]*"/)![0];
    for (const live of ["running", "background"] as const) {
      expect(dot(live)).toContain("animate-pulse");
      expect(dot(live)).toContain("bg-live");
      expect(dot(live)).toContain("motion-reduce:animate-none");
    }
    expect(dot("failed")).toContain("bg-danger");
    expect(dot("completed")).toContain("bg-good");
    expect(dot("aborted")).toContain("bg-muted");
    expect(dot("completed")).not.toContain("animate-pulse");
  });
});
