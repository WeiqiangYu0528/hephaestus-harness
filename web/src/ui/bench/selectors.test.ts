// `ui/bench/selectors.ts`'s pure functions (docs/plans/ui-product-pass.md U4). No DOM, no
// renderer (Global Constraint 13, `vitest.config.ts`'s own `environment: "node"` ruling) -- the
// same split `ui/TodoPanel.test.ts`/`ui/DiffPanel.test.ts`/`ui/Transcript.test.ts` already
// establish for a `ui/` component whose real decisions are plain functions.
//
// What these tests are actually protecting: every one of the bench's five figures is a claim
// about the session, and the honest answer for "nothing has read this section yet" is `null`,
// never a `0` (Global Constraint 10). Several cases below exist only to pin that distinction.
import { describe, expect, it } from "vitest";

import type { ChatItem } from "../../runtime/store";
import type { McpFingerprint } from "../../wire/generated/McpFingerprint";
import type { McpStatus } from "../../wire/generated/McpStatus";
import type { ObjectId } from "../../wire/generated/ObjectId";
import type { SessionId } from "../../wire/generated/SessionId";
import type { ToolCallId } from "../../wire/generated/ToolCallId";
import type { TurnId } from "../../wire/generated/TurnId";
import type { VcsStatus } from "../../wire/generated/VcsStatus";
import type { BenchChanges } from "./selectors";
import {
  benchChildren,
  benchChildrenFigure,
  benchMcpFigure,
  benchMcpRows,
  benchSkills,
  benchSkillsFigure,
  changesFigure,
  frozenCatalogCounts,
  frozenCatalogInChat,
  latestChanges,
  mcpHealth,
} from "./selectors";

const CAPTURED: VcsStatus = {
  status: "captured",
  root: "/repo",
  base: "0".repeat(40) as ObjectId,
  head: "1".repeat(40) as ObjectId,
};

function snapshot(turn: number, added: number | null, removed: number | null, files: number): BenchChanges {
  return {
    kind: "workspace_snapshotted",
    turn: turn as TurnId,
    status: CAPTURED,
    files: Array.from({ length: files }, (_, i) => ({
      path: `src/f${i}.rs`,
      previous_path: null,
      status: "modified" as const,
      added,
      removed,
    })),
    truncated: false,
    omitted_files: 0,
    added: added === null ? null : added * files,
    removed: removed === null ? null : removed * files,
  };
}

function mcpItem(server: string, status: McpStatus, definitionChanged = false): ChatItem {
  return { kind: "mcp_server_observed", server, status, definitionChanged, toolNames: [] };
}

function taskCard(session: string, description: string, status: "running" | "completed" | "failed" | "aborted"): ChatItem {
  return {
    kind: "tool",
    card: {
      call: `call-${session}` as ToolCallId,
      name: "task",
      summary: description,
      state: { kind: "running" },
      index: 1,
      durationMs: null,
      exitCode: null,
      child: { session: session as SessionId, description, status },
      ranUnaskedInAuto: false,
    },
  };
}

function skillNote(text: string): ChatItem {
  return { kind: "origin_note", origin: "skill", text, images: [] };
}

describe("latestChanges -- the newest turn snapshot, not the first", () => {
  it("is null for a log with no snapshot in it", () => {
    expect(latestChanges([{ kind: "notice", text: "hello" }])).toBeNull();
  });

  it("returns the LAST snapshot when a session has run several turns", () => {
    const items = [snapshot(1, 1, 1, 1), { kind: "notice" as const, text: "x" }, snapshot(2, 2, 2, 3)];
    expect(latestChanges(items)?.turn).toBe(2);
  });
});

describe("changesFigure -- +A -B, or an honest absence", () => {
  it("is null when there is no snapshot at all", () => {
    expect(changesFigure(null)).toBeNull();
  });

  it("sums the manifest's own aggregate", () => {
    expect(changesFigure(snapshot(1, 4, 2, 3))).toBe("+12 -6");
  });

  it("prints 'binary' -- never '?', never 0 -- for an all-binary manifest whose counts are genuinely unknown (defect fix)", () => {
    expect(changesFigure(snapshot(1, null, null, 2))).toBe("binary");
  });

  it("is null for a non-captured status: there is no count to state, only a sentence", () => {
    const item = { ...snapshot(1, 1, 1, 1), status: { status: "no_repository" as const } };
    expect(changesFigure(item)).toBeNull();
  });

  it("is null for a ZERO delta -- an empty manifest, or files that only moved: the line below already says 'no file changes this turn'", () => {
    expect(changesFigure(snapshot(1, 0, 0, 0))).toBeNull();
    expect(changesFigure(snapshot(1, 0, 0, 3))).toBeNull();
  });

  it("a one-sided zero is a real figure and is still printed", () => {
    expect(changesFigure(snapshot(1, 4, 0, 1))).toBe("+4 -0");
    expect(changesFigure(snapshot(1, 0, 2, 1))).toBe("+0 -2");
  });
});

describe("frozenCatalogCounts -- reading the session's own <available_skills> block", () => {
  it("is null for a message that is not the catalog block", () => {
    expect(frozenCatalogCounts('<skill name="code-review">…</skill>')).toBeNull();
  });

  it("counts one entry per rendered `- name: description` line", () => {
    const block = "<available_skills>\nprose line\n\n- a: does a\n- b: does b\n</available_skills>";
    expect(frozenCatalogCounts(block)).toEqual({ listed: 2, omitted: 0 });
  });

  it("reads the omission footer's own figure instead of counting it as a skill", () => {
    const block = "<available_skills>\n- a: does a\n- (3 more skills omitted: the catalog budget is 8192 bytes)\n</available_skills>";
    expect(frozenCatalogCounts(block)).toEqual({ listed: 1, omitted: 3 });
  });
});

describe("benchSkills -- the live catalog, the frozen count, or an honest nothing", () => {
  const catalog = {
    listed: [{ name: "a", description: "does a", root: 0, path: "/r/a", unparsed_keys: [], disallowed_tools_present: false }],
    skipped: [{ name: "b", root: 0, path: "/r/b", reason: "no frontmatter" }],
    roots: [],
    catalogDigestAtSessionStart: null,
    catalogDigestNow: "d",
  };

  it("prefers the live skill/list catalog when one has landed", () => {
    const result = benchSkills(catalog, [skillNote("<available_skills>\n- a: does a\n</available_skills>")]);
    expect(result.kind).toBe("catalog");
    expect(benchSkillsFigure(result)).toBe("1 listed · 1 skipped");
  });

  it("falls back to the frozen catalog's count when skill/list has never run", () => {
    const result = benchSkills(null, [skillNote("<available_skills>\n- a: does a\n- b: does b\n</available_skills>")]);
    expect(result).toEqual({ kind: "frozen", listed: 2, omitted: 0 });
    expect(benchSkillsFigure(result)).toBe("2 named");
  });

  it("says nothing at all -- no zero -- when neither exists", () => {
    const result = benchSkills(null, [{ kind: "notice", text: "x" }]);
    expect(result).toEqual({ kind: "none" });
    expect(benchSkillsFigure(result)).toBeNull();
  });

  it("ignores a non-catalog skill origin note when looking for the frozen block", () => {
    expect(frozenCatalogInChat([skillNote('<skill name="a">body</skill>')])).toBeNull();
  });
});

describe("benchMcpRows -- one row per server, newest observation winning", () => {
  it("is empty for a log that has never observed a server", () => {
    expect(benchMcpRows([{ kind: "notice", text: "x" }])).toEqual([]);
    expect(benchMcpFigure([])).toBeNull();
  });

  it("collapses repeated observations of one server to its latest status, keeping first-seen order", () => {
    const rows = benchMcpRows([
      mcpItem("fs", { status: "unreachable", detail: "spawn failed" }),
      mcpItem("db", { status: "ready", tools: 3, server_name: "db", server_version: "1.0" }),
      mcpItem("fs", { status: "ready", tools: 7, server_name: "fs", server_version: "2.0" }),
    ]);
    expect(rows.map((row) => row.server)).toEqual(["fs", "db"]);
    expect(rows[0]?.status.status).toBe("ready");
    expect(benchMcpFigure(rows)).toBe("2/2 ready");
  });

  it("carries the definition-changed flag through for the re-ask row", () => {
    const rows = benchMcpRows([mcpItem("fs", { status: "not_approved", fingerprint: "f0" as McpFingerprint }, true)]);
    expect(rows[0]?.definitionChanged).toBe(true);
  });
});

describe("mcpHealth -- ready / idle / down, nothing live in a server's health", () => {
  it("is ready only for an actually-ready server", () => {
    expect(mcpHealth({ status: "ready", tools: 1, server_name: "s", server_version: "1" })).toBe("ready");
  });

  it("treats configured-but-off and unapproved as idle, neither good nor bad", () => {
    expect(mcpHealth({ status: "disabled", reason: "HEPHAESTUS_MCP=0" })).toBe("idle");
    expect(mcpHealth({ status: "not_approved", fingerprint: "f0" as McpFingerprint })).toBe("idle");
    expect(mcpHealth({ status: "not_configured" })).toBe("idle");
  });

  it("treats every failure to reach or speak to a server as down", () => {
    expect(mcpHealth({ status: "unreachable", detail: "x" })).toBe("down");
    expect(mcpHealth({ status: "handshake_failed", detail: "x" })).toBe("down");
    expect(mcpHealth({ status: "protocol_error", detail: "x" })).toBe("down");
    expect(mcpHealth({ status: "unsupported_transport", detail: "x" })).toBe("down");
    expect(mcpHealth({ status: "timeout", stage: "initialize" })).toBe("down");
  });
});

describe("benchChildren -- every child session, live or settled", () => {
  it("is empty when no task card has spawned one", () => {
    expect(benchChildren([{ kind: "notice", text: "x" }])).toEqual([]);
    expect(benchChildrenFigure([])).toBeNull();
  });

  it("dedupes a replayed spawn by session id, newest state winning", () => {
    const rows = benchChildren([taskCard("s1", "review the diff", "running"), taskCard("s1", "review the diff", "completed")]);
    expect(rows).toEqual([{ session: "s1", description: "review the diff", status: "completed" }]);
    expect(benchChildrenFigure(rows)).toBe("1 settled");
  });

  it("counts the running ones -- the bench's one live reading", () => {
    const rows = benchChildren([taskCard("s1", "a", "completed"), taskCard("s2", "b", "running")]);
    expect(rows.map((row) => row.session)).toEqual(["s1", "s2"]);
    expect(benchChildrenFigure(rows)).toBe("2 · 1 running");
  });
});
