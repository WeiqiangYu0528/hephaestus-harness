// `Transcript.tsx`'s own pure text helper (compaction-plan.md Task 12), tested the same way
// `DiffPanel.test.ts` tests `classifyDiffLines`/`diffCollapsedLine`/`honestyLineForNoSnapshot`:
// no DOM, no renderer (Global Constraint 13, `vitest.config.ts`'s own `environment: "node"`
// ruling) -- `Transcript` itself holds no state of its own worth calling as a plain function, but
// `causeText` is a total, pure function over `ShadowCause` and is exported for exactly this.
//
// Defect fix, 2026-09-02: `causeText` used to embed log jargon ("node(s)", the raw "->" arrow)
// that a person reading the transcript never typed and would not recognize. These cases assert
// the human wording that replaced it -- verbatim against `crates/tui/src/render.rs`'s
// `shadow_cause_detail_uses_human_wording_not_log_jargon` test, so a wording change on either
// side without the other is a defect, not a style choice.
import type { ReactNode } from "react";
import { isValidElement } from "react";
import { describe, expect, it } from "vitest";

import type { DiffRenderContext, ImageRenderContext } from "./Transcript";
import {
  TranscriptList,
  causeText,
  hookDecisionText,
  hookOutcomeSentence,
  hookOutcomeText,
  hookReasonText,
  isInFlight,
  latestSeq,
  mcpDefinitionChangedText,
  mcpStatusText,
  permissionModeChangedText,
  skillNoteLabel,
} from "./Transcript";
import type { ChatItem } from "../runtime/store";
import { sanitize } from "../runtime/store";
import type { HookDecision } from "../wire/generated/HookDecision";
import type { HookHandlerId } from "../wire/generated/HookHandlerId";
import type { HookOutcome } from "../wire/generated/HookOutcome";
import type { McpStatus } from "../wire/generated/McpStatus";
import type { PermissionMode } from "../wire/generated/PermissionMode";
import type { Seq } from "../wire/generated/Seq";
import type { ShadowCause } from "../wire/generated/ShadowCause";
import type { ToolCallId } from "../wire/generated/ToolCallId";

describe("causeText -- human wording, no log jargon (compaction.md §9.1 item 4, defect fix 2026-09-02)", () => {
  it("a pruning cause names the tool-output count in plain words, plural by default", () => {
    const cause: ShadowCause = { cause: "pruning", nodes_pruned: 5 };
    const text = causeText(cause);
    expect(text).toBe("5 tool outputs trimmed");
    // No log jargon: neither "node" nor "shadow" ever appears in this sentence.
    expect(text).not.toContain("node");
    expect(text).not.toContain("shadow");
    // A `0 -> 0` delta would be a lie (Global Constraint 10): the honest shape is that no arrow
    // or token count ever appears for this cause at all, not a zeroed pair.
    expect(text).not.toContain("→");
    expect(text).not.toContain("tokens");
  });

  it("a pruning cause of exactly one uses the singular", () => {
    const text = causeText({ cause: "pruning", nodes_pruned: 1 });
    expect(text).toBe("1 tool output trimmed");
  });

  it("a summary cause shows the model and the tokens_before -> tokens_after delta, grouped", () => {
    const cause: ShadowCause = { cause: "summary", model: "claude-x", tokens_before: 1200, tokens_after: 400 };
    const text = causeText(cause);
    expect(text).toBe("summarized by claude-x (1,200 → 400 tokens)");
  });

  it("an oversized_output cause (pre-existing eviction, unrelated to compaction) is untouched -- names bytes, tokens, and the saved path", () => {
    const cause: ShadowCause = { cause: "oversized_output", path: "/tmp/evicted.txt", bytes: 5000, tokens: 900 };
    const text = causeText(cause);
    expect(text).toContain("5000 bytes");
    expect(text).toContain("900 tokens");
    expect(text).toContain("/tmp/evicted.txt");
  });

  it("the three causes render distinct text -- the projection never collapses two causes into the same sentence", () => {
    const texts = [
      causeText({ cause: "pruning", nodes_pruned: 1 }),
      causeText({ cause: "summary", model: "m", tokens_before: 1, tokens_after: 1 }),
      causeText({ cause: "oversized_output", path: "/p", bytes: 1, tokens: 1 }),
    ];
    expect(new Set(texts).size).toBe(3);
  });
});

// skills.md §10.1 (skills-plan.md Task 16): the collapsed header a `UserOrigin::Skill` origin
// note renders (`ui/Transcript.tsx`'s `SkillOriginNote`) -- tested at the pure-function level,
// the same "no DOM, no renderer" discipline `causeText`'s own header doc states, since
// `vitest.config.ts` runs this suite under `environment: "node"` (Global Constraint 13).
// `crates/tui/src/render.rs`'s own `skill_note_label` tests are the parity oracle: both sides
// must agree the worked example (2150 bytes -> "2.1 KB") comes out identically.
describe("skillNoteLabel -- the collapsed `▸ skill: <name> (<KB>)` header (skills.md §10.1)", () => {
  it("pulls the name off a <skill name=\"…\"> wrapper and reports the WHOLE text's own byte size", () => {
    const body = '<skill name="code-review" path="/repo/.hephaestus/skills/code-review">\nbody text here\n</skill>';
    const label = skillNoteLabel(body);
    expect(label.startsWith("skill: code-review (")).toBe(true);
    expect(label.endsWith(" KB)")).toBe(true);
  });

  it("falls back to \"skill catalog (<KB>)\" for the wrapper-less <available_skills> message", () => {
    const catalog = "<available_skills>\n- code-review: review a diff\n</available_skills>";
    const label = skillNoteLabel(catalog);
    expect(label.startsWith("skill catalog (")).toBe(true);
    expect(label.endsWith(" KB)")).toBe(true);
  });

  // `crates/tui/src/render.rs`'s own worked example, ported verbatim: 2150 bytes / 1024 =
  // 2.0996… -> "2.1 KB".
  it("matches the TUI's own worked example: 2150 bytes -> 2.1 KB", () => {
    const wrapper = '<skill name="code-review" path="/x"></skill>';
    const body = "a".repeat(2150 - wrapper.length);
    const text = `<skill name="code-review" path="/x">${body}</skill>`;
    expect(new TextEncoder().encode(text).length).toBe(2150);
    expect(skillNoteLabel(text)).toBe("skill: code-review (2.1 KB)");
  });

  it("uses the BYTE length, not the UTF-16 code-unit length, for a non-ASCII body", () => {
    // Each "é" is one UTF-16 code unit but two UTF-8 bytes -- a label computed off
    // `string.length` instead of the byte count would under-report the size.
    const body = '<skill name="x" path="/x">' + "é".repeat(600) + "</skill>";
    expect(body.length).toBeLessThan(new TextEncoder().encode(body).length);
    const label = skillNoteLabel(body);
    const kb = new TextEncoder().encode(body).length / 1024;
    expect(label).toBe(`skill: x (${kb.toFixed(1)} KB)`);
  });
});

// mcp-plan.md Task 15 (mcp.md §5.3, §8.3): `mcpStatusText`/`mcpDefinitionChangedText`, tested the
// same "no DOM, no renderer" way `causeText`'s own suite above is (`vitest.config.ts`'s
// `environment: "node"` ruling, Global Constraint 13).
describe("mcpStatusText -- one sentence per McpStatus variant, mirroring mcp.md §5.3's table (mcp-plan.md Task 15)", () => {
  it("ready names the tool count and the server's own self-reported name/version", () => {
    const status: McpStatus = { status: "ready", tools: 3, server_name: "acme-server", server_version: "1.2.0" };
    expect(mcpStatusText(status)).toBe("ready (3 tools) — acme-server 1.2.0");
  });

  it("not_configured, disabled, not_approved, unreachable, handshake_failed, unsupported_transport, protocol_error, and timeout each get their own sentence", () => {
    expect(mcpStatusText({ status: "not_configured" })).toContain("no MCP servers are configured");
    expect(mcpStatusText({ status: "disabled", reason: "HEPH_ACME_TOKEN is unset" })).toBe("disabled — HEPH_ACME_TOKEN is unset");
    expect(mcpStatusText({ status: "not_approved", fingerprint: "f".repeat(64) as never })).toContain("not approved");
    expect(mcpStatusText({ status: "unreachable", detail: "connection refused" })).toBe("unreachable — connection refused");
    expect(mcpStatusText({ status: "handshake_failed", detail: "timed out mid-frame" })).toBe("handshake failed — timed out mid-frame");
    expect(mcpStatusText({ status: "unsupported_transport", detail: "text/event-stream" })).toBe("unsupported transport — text/event-stream");
    expect(mcpStatusText({ status: "protocol_error", detail: "not valid JSON-RPC" })).toBe("protocol error — not valid JSON-RPC");
    expect(mcpStatusText({ status: "timeout", stage: "spawn" })).toBe("timed out at spawn");
  });

  it("all nine variants render distinct text -- the projection never collapses two statuses into the same sentence", () => {
    const statuses: McpStatus[] = [
      { status: "ready", tools: 1, server_name: "s", server_version: "1" },
      { status: "not_configured" },
      { status: "disabled", reason: "r" },
      { status: "not_approved", fingerprint: "f".repeat(64) as never },
      { status: "unreachable", detail: "d" },
      { status: "handshake_failed", detail: "d" },
      { status: "unsupported_transport", detail: "d" },
      { status: "protocol_error", detail: "d" },
      { status: "timeout", stage: "spawn" },
    ];
    const texts = statuses.map(mcpStatusText);
    expect(new Set(texts).size).toBe(9);
  });

  // Constraint 20: `detail` is server-supplied text reaching a review surface -- the sanitizer
  // applies to `mcpStatusText`'s output at the exact same render step `causeText`'s own output
  // crosses it at (`buildRenderers`'s `mcp_server_observed` arm, `strict` profile).
  it("the sanitizer fires on a bidi override (U+202E) inside a detail", () => {
    const status: McpStatus = { status: "unreachable", detail: "connection refused ‮gpj.exe" };
    const { flags } = sanitize(mcpStatusText(status), "strict");
    expect(flags.bidi).toBe(true);
  });
});

describe("mcpDefinitionChangedText -- the mcp_server_observed row's second line (mcp.md §2.7's re-ask evidence)", () => {
  it("names the fact plainly when no tools are known (every non-Ready status)", () => {
    expect(mcpDefinitionChangedText([])).toBe("definition changed since it was approved");
  });

  it("names what the server currently advertises when tool names are known", () => {
    expect(mcpDefinitionChangedText(["search", "fetch"])).toBe("definition changed since it was approved (now advertises: search, fetch)");
  });

  // Constraint 20: tool names are server-supplied text reaching a review surface too.
  it("the sanitizer fires on a bidi override (U+202E) inside a tool name", () => {
    const { flags } = sanitize(mcpDefinitionChangedText(["search‮gpj.exe"]), "strict");
    expect(flags.bidi).toBe(true);
  });
});

// hooks-plan.md Task 9 (hooks.md §6.3, §7.1, §7.3): `hookOutcomeText`/`hookDecisionText`/
// `hookOutcomeSentence`/`hookReasonText`, tested the same "no DOM, no renderer" way
// `mcpStatusText`'s own suite above is (`vitest.config.ts`'s `environment: "node"` ruling, Global
// Constraint 13).
describe("hookOutcomeText -- one sentence per HookOutcome variant (hooks.md §6.3, §7.1)", () => {
  it("names the exit code for Exited", () => {
    expect(hookOutcomeText({ outcome: "exited", code: 2 })).toBe("exited 2");
    expect(hookOutcomeText({ outcome: "exited", code: 0 })).toBe("exited 0");
  });

  it("missing_binary, spawn_failed, timed_out, and detached each get their own sentence", () => {
    expect(hookOutcomeText({ outcome: "missing_binary" })).toContain("binary not found");
    expect(hookOutcomeText({ outcome: "spawn_failed" })).toContain("failed to spawn");
    expect(hookOutcomeText({ outcome: "timed_out" })).toContain("timed out");
    expect(hookOutcomeText({ outcome: "detached" })).toContain("detached");
  });

  it("all five variants render distinct text -- the projection never collapses two outcomes into the same sentence", () => {
    const outcomes: HookOutcome[] = [
      { outcome: "exited", code: 0 },
      { outcome: "missing_binary" },
      { outcome: "spawn_failed" },
      { outcome: "timed_out" },
      { outcome: "detached" },
    ];
    expect(new Set(outcomes.map(hookOutcomeText)).size).toBe(5);
  });
});

describe("hookDecisionText -- one sentence per HookDecision variant (hooks.md §4.3, §7.1)", () => {
  it("all six variants render distinct text -- the fold's own vocabulary, never collapsed", () => {
    const decisions: HookDecision[] = ["no_opinion", "ask", "deny", "context", "halt", "unparseable"];
    expect(new Set(decisions.map(hookDecisionText)).size).toBe(6);
  });
});

describe("hookOutcomeSentence -- the hook_settled row's first line (hooks.md §7.3)", () => {
  it("varying the outcome alone changes the sentence", () => {
    const a = hookOutcomeSentence({ outcome: "exited", code: 0 }, "no_opinion");
    const b = hookOutcomeSentence({ outcome: "timed_out" }, "no_opinion");
    expect(a).not.toBe(b);
  });

  it("varying the decision alone changes the sentence", () => {
    const a = hookOutcomeSentence({ outcome: "exited", code: 2 }, "deny");
    const b = hookOutcomeSentence({ outcome: "exited", code: 2 }, "ask");
    expect(a).not.toBe(b);
  });
});

describe("hookReasonText -- the hook_settled row's second line (hooks.md §6.3, §7.3)", () => {
  it("returns the trimmed stderr_summary verbatim when it is non-empty", () => {
    expect(hookReasonText("  blocked: writes to .env are not allowed  ")).toBe("blocked: writes to .env are not allowed");
  });

  it("says so honestly, rather than rendering a blank line, when stderr_summary is empty", () => {
    expect(hookReasonText("")).toBe("no reason given");
    expect(hookReasonText("   ")).toBe("no reason given");
  });

  // Constraint 20/22: stderr is the hook's own untrusted, third-party text reaching a review
  // surface -- the sanitizer applies to it exactly as it does to `mcpStatusText`'s `detail`
  // (the case immediately above's own comment).
  it("the sanitizer fires on a bidi override (U+202E) inside the reason", () => {
    const { flags } = sanitize(hookReasonText("blocked ‮gpj.exe"), "strict");
    expect(flags.bidi).toBe(true);
  });
});

describe("permissionModeChangedText -- the permission_mode_changed row's text (permission-modes.md §5.3, Global Constraint 22)", () => {
  it("both directions read their own distinct sentence, in the spec's own words", () => {
    expect(permissionModeChangedText("ask", "plan", false)).toBe("permission mode · ask → plan");
    expect(permissionModeChangedText("plan", "ask", false)).toBe("permission mode · plan → ask");
  });

  it("reads the auto arm's own sentence too", () => {
    expect(permissionModeChangedText("ask", "auto", false)).toBe("permission mode · ask → auto");
  });

  it("pending appends the 'next turn' affordance; a resolved change carries no such suffix", () => {
    expect(permissionModeChangedText("ask", "plan", true)).toBe("permission mode · ask → plan (next turn)");
    expect(permissionModeChangedText("ask", "plan", false)).not.toContain("next turn");
  });

  it("every PermissionMode arm has a label -- a total record, so a third arm is a compile error, not a silent gap", () => {
    const modes: PermissionMode[] = ["ask", "plan", "auto"];
    for (const mode of modes) {
      expect(permissionModeChangedText(mode, mode, false)).toContain(mode);
    }
  });
});

// ---------------------------------------------------------------------------------------
// THE SEQ RAIL (U3, docs/plans/ui-product-pass.md §Signature item 1). Two halves, tested two
// ways: `isInFlight` is a total, pure predicate over `ChatItem` and is asserted directly, like
// `causeText` above; the rail's MARKUP is asserted by calling `TranscriptList` as a plain
// function and walking the element tree it returns -- the technique `ToolCard.test.ts`
// established for this codebase (no jsdom, no renderer, Global Constraint 13 /
// `vitest.config.ts`'s `environment: "node"` ruling). `TranscriptList` itself invokes no hooks
// (`SkillOriginNote`'s `useState` lives inside a nested COMPONENT, referenced as an element and
// never called here), so calling it directly is legitimate rather than a trick.
//
// `TranscriptList` is the renamed half of a defect-fix split (follow-live auto-scroll): the
// EXPORTED `Transcript` -- what `ui/App.tsx` actually renders -- now owns the scroll-follow
// hooks (`useRef`/`useState`/`useLayoutEffect`, `ui/scrollFollow.ts`'s own header doc on why
// that logic is a separate pure module) and is therefore Playwright's territory exactly the way
// `ui/ModelChip.tsx`'s own stateful component already is (`ModelChip.test.ts`'s header doc: the
// menu state MACHINE is pure functions tested directly; the `useState`-holding component itself
// is never called as a plain function there either). `TranscriptList` is what stayed hook-free,
// renamed so the two are never confused at a glance.
// ---------------------------------------------------------------------------------------

/** Every element under `node` whose props carry `attr`, depth-first -- `ToolCard.test.ts`'s own
 * `findByAttr`, widened from "the first" to "all of them" because the rail's whole point is one
 * tick PER ITEM. Nested function components (`ToolCard`, `DiffPanel`, `SkillOriginNote`) are
 * left as unexpanded elements: the rail is drawn by `Transcript` itself, above them. */
function collectByAttr(node: ReactNode, attr: string): Record<string, unknown>[] {
  if (node === null || node === undefined || typeof node === "boolean" || typeof node === "string" || typeof node === "number") {
    return [];
  }
  if (Array.isArray(node)) {
    return (node as readonly ReactNode[]).flatMap((child) => collectByAttr(child, attr));
  }
  if (isValidElement(node)) {
    const props = node.props as Record<string, unknown>;
    const here = attr in props ? [props] : [];
    return [...here, ...collectByAttr(props.children as ReactNode, attr)];
  }
  return [];
}

const NO_IMAGES: ImageRenderContext = { served: false, getObjectUrl: () => undefined };
const NO_DIFFS: DiffRenderContext = { diffFor: () => undefined, onFetchDiff: () => undefined };

function rows(items: readonly ChatItem[]): Record<string, unknown>[] {
  const tree = TranscriptList({ items, imageContext: NO_IMAGES, diffContext: NO_DIFFS, onWatch: () => undefined });
  return collectByAttr(tree, "data-seq");
}

type ToolItem = Extract<ChatItem, { kind: "tool" }>;

const runningCard = (seq?: number): ToolItem => ({
  kind: "tool",
  seq: seq as Seq | undefined,
  card: {
    call: "c1" as ToolCallId,
    name: "bash",
    summary: "ls",
    state: { kind: "running" },
    index: 1,
    durationMs: null,
    exitCode: null,
    child: null,
    ranUnaskedInAuto: false,
  },
});

describe("isInFlight -- which tick glows (U3)", () => {
  it("is true for exactly the three states the log itself calls unfinished", () => {
    expect(isInFlight({ kind: "streaming", step: { turn: 0 as never, step: 0 }, thinking: "", text: "" })).toBe(true);
    expect(isInFlight({ kind: "compacting" })).toBe(true);
    expect(isInFlight(runningCard())).toBe(true);
  });

  it("is false once a tool card has resolved, in every terminal state", () => {
    const resolved = (state: ToolItem["card"]["state"]): ToolItem => {
      const base = runningCard(1);
      return { ...base, card: { ...base.card, state } };
    };
    expect(isInFlight(resolved({ kind: "ok", preview: ["done"] }))).toBe(false);
    expect(isInFlight(resolved({ kind: "failed", message: "boom" }))).toBe(false);
    expect(isInFlight(resolved({ kind: "skipped", reason: "denied", message: "no" }))).toBe(false);
  });

  it("is false for a pending local echo -- unresolved is not the same fact as happening", () => {
    expect(isInFlight({ kind: "user", text: "typed", echo: "pending", images: [] })).toBe(false);
  });

  it("is false for settled rows, including the compaction that has already landed", () => {
    expect(isInFlight({ kind: "assistant", thinking: "", text: "hi", images: [] })).toBe(false);
    expect(isInFlight({ kind: "session_start", tools: 3 })).toBe(false);
    expect(isInFlight({ kind: "compacted", cause: { cause: "pruning", nodes_pruned: 2 }, strategy: "prune" })).toBe(false);
    expect(isInFlight({ kind: "notice", text: "not connected" })).toBe(false);
  });
});

describe("the seq rail's markup (U3)", () => {
  it("draws exactly one tick row per item, in order", () => {
    const items: ChatItem[] = [
      { kind: "session_start", tools: 2, seq: 4 as Seq },
      { kind: "user", text: "hello", echo: "confirmed", images: [], seq: 5 as Seq },
      runningCard(6),
    ];
    expect(rows(items)).toHaveLength(3);
    expect(rows(items).map((r) => r["data-seq"])).toEqual([4, 5, 6]);
  });

  it("omits data-seq entirely for a row no journal event backs -- absence, never a fabricated 0", () => {
    const [row] = rows([{ kind: "user", text: "typed", echo: "pending", images: [] }]);
    expect(row?.["data-seq"]).toBeUndefined();
  });

  it("marks only the in-flight row data-live, and leaves every settled row without the attribute", () => {
    const items: ChatItem[] = [
      { kind: "user", text: "hello", echo: "confirmed", images: [], seq: 1 as Seq },
      runningCard(2),
      { kind: "assistant", thinking: "", text: "done", images: [], seq: 3 as Seq },
    ];
    expect(rows(items).map((r) => r["data-live"])).toEqual([undefined, "true", undefined]);
  });

  it("keeps exactly one role=listitem per item -- the rail adds a wrapper, never a second item", () => {
    const items: ChatItem[] = [
      { kind: "session_start", tools: 0, seq: 0 as Seq },
      { kind: "notice", text: "no provider is configured" },
    ];
    const tree = TranscriptList({ items, imageContext: NO_IMAGES, diffContext: NO_DIFFS, onWatch: () => undefined });
    const listitems = collectByAttr(tree, "role").filter((props) => props.role === "listitem");
    expect(listitems).toHaveLength(2);
  });
});

describe("latestSeq -- the newest stamped Seq in the log (follow-live auto-scroll's own 'jump to latest' figure)", () => {
  it("is undefined for a log with no stamped row at all", () => {
    expect(latestSeq([{ kind: "notice", text: "not connected" }])).toBeUndefined();
  });

  it("is the newest, not the first", () => {
    const items: ChatItem[] = [
      { kind: "session_start", tools: 2, seq: 1 as Seq },
      { kind: "user", text: "hello", echo: "confirmed", images: [], seq: 5 as Seq },
    ];
    expect(latestSeq(items)).toBe(5);
  });

  it("skips a trailing client-authored row with no seq of its own and reports the last STAMPED one", () => {
    const items: ChatItem[] = [
      { kind: "user", text: "hello", echo: "confirmed", images: [], seq: 3 as Seq },
      { kind: "user", text: "typed", echo: "pending", images: [] },
    ];
    expect(latestSeq(items)).toBe(3);
  });
});

describe("TranscriptList's jump-to-latest affordance (follow-live auto-scroll, defect fix)", () => {
  const items: ChatItem[] = [{ kind: "user", text: "hello", echo: "confirmed", images: [], seq: 7 as Seq }];

  it("renders no [data-jump-latest] element when jumpToLatest is left undefined -- the plain layer-1 call shape", () => {
    const tree = TranscriptList({ items, imageContext: NO_IMAGES, diffContext: NO_DIFFS, onWatch: () => undefined });
    expect(collectByAttr(tree, "data-jump-latest")).toHaveLength(0);
  });

  it("renders no [data-jump-latest] element when jumpToLatest.visible is false", () => {
    const tree = TranscriptList({
      items,
      imageContext: NO_IMAGES,
      diffContext: NO_DIFFS,
      onWatch: () => undefined,
      jumpToLatest: { visible: false, onClick: () => undefined },
    });
    expect(collectByAttr(tree, "data-jump-latest")).toHaveLength(0);
  });

  it("renders [data-jump-latest] and names the newest seq when jumpToLatest.visible is true", () => {
    const tree = TranscriptList({
      items,
      imageContext: NO_IMAGES,
      diffContext: NO_DIFFS,
      onWatch: () => undefined,
      jumpToLatest: { visible: true, onClick: () => undefined },
    });
    expect(collectByAttr(tree, "data-jump-latest")).toHaveLength(1);
  });
});

// DEFENSIVE, ruled-out candidate from the follow-live auto-scroll defect investigation: the
// coordinator's report raised the possibility that `ui/Transcript.tsx`'s `scrollContainerRef`/
// `onScroll` might land on a DIFFERENT element than the one that actually scrolls -- App.tsx
// owning the real `overflow-y-auto` container around a Transcript that measures something else,
// which would make `scrollHeight <= clientHeight` always read "at bottom" with nothing to act on.
// That was NOT this defect (the real cause was `ui/scrollFollow.ts`'s `transcriptContentSignal`,
// see that file and its own test's header docs), but the two are cheap to tell apart structurally
// and worth pinning so a future refactor cannot reintroduce the wrong-element version silently:
// `TranscriptList`'s returned tree IS the `<section>` carrying `overflow-y-auto`, and
// `scrollContainerRef`/`onScroll` are props on that exact same root element, not on some child or
// ancestor.
describe("TranscriptList wires the scroll ref/handler to the element that actually scrolls (defensive, follow-live auto-scroll)", () => {
  it("the returned root element is the overflow-y-auto section, and scrollContainerRef/onScroll are props on THAT element", () => {
    const scrollContainerRef = { current: null };
    const onScroll = (): void => undefined;
    const tree = TranscriptList({
      items: [{ kind: "notice", text: "no provider is configured" }],
      imageContext: NO_IMAGES,
      diffContext: NO_DIFFS,
      onWatch: () => undefined,
      scrollContainerRef,
      onScroll,
    });

    expect(isValidElement(tree)).toBe(true);
    expect(tree.type).toBe("section");
    const props = tree.props as Record<string, unknown>;
    expect(typeof props.className).toBe("string");
    expect(props.className as string).toContain("overflow-y-auto");
    // The SAME ref object and the SAME handler passed in -- not a copy, not a wrapper, and not
    // attached to any nested element instead of the root.
    expect(props.ref).toBe(scrollContainerRef);
    expect(props.onScroll).toBe(onScroll);
  });
});

// hooks-plan.md Task 9 (hooks.md §7.3): the `hook_settled` row's markup, tested the same way U3's
// seq rail markup immediately above is -- `TranscriptList` called directly, no DOM (Global
// Constraint 13), walking the returned element tree with `collectByAttr`. `Transcript` itself
// now owns the scroll-follow hooks (`useRef`/`useState`/`useLayoutEffect`) and can no longer be
// called as a plain function -- see this file's header doc above `collectByAttr` for why
// `TranscriptList` is the hook-free half these markup tests target.
describe("hook_settled row's markup (hooks-plan.md Task 9, hooks.md §7.3, form copied from mcp_server_observed)", () => {
  const exited: HookOutcome = { outcome: "exited", code: 2 };

  function hookItem(decision: HookDecision, reason = "blocked: writes to .env are not allowed"): ChatItem {
    return {
      kind: "hook_settled",
      handler: "user:PreToolUse:0:0" as HookHandlerId,
      outcome: exited,
      decision,
      reason,
    };
  }

  function tree(item: ChatItem) {
    return TranscriptList({ items: [item], imageContext: NO_IMAGES, diffContext: NO_DIFFS, onWatch: () => undefined });
  }

  it("renders one META listitem carrying data-chat-kind and a data-hook-decision status attribute", () => {
    const [row] = collectByAttr(tree(hookItem("no_opinion")), "data-chat-kind").filter((props) => props["data-chat-kind"] === "hook_settled");
    expect(row).toBeDefined();
    expect(row?.["data-hook-decision"]).toBe("no_opinion");
  });

  // hooks.md §7.3's own ruling: the second, role="alert" line appears ONLY when the hook actually
  // changed the outcome -- `decision` is `Deny` or `Ask` -- and not for any of the other four.
  it("shows the second role=alert line only for Deny and Ask, never for no_opinion/context/halt/unparseable", () => {
    const withoutAlert: HookDecision[] = ["no_opinion", "context", "halt", "unparseable"];
    for (const decision of withoutAlert) {
      const alerts = collectByAttr(tree(hookItem(decision)), "role").filter((props) => props.role === "alert");
      expect(alerts, decision).toHaveLength(0);
    }

    const withAlert: HookDecision[] = ["deny", "ask"];
    for (const decision of withAlert) {
      const alerts = collectByAttr(tree(hookItem(decision)), "role").filter((props) => props.role === "alert");
      expect(alerts, decision).toHaveLength(1);
    }
  });

  it("keeps exactly one role=listitem per hook_settled item -- the alert line is a child, never a second item", () => {
    const listitems = collectByAttr(tree(hookItem("deny")), "role").filter((props) => props.role === "listitem");
    expect(listitems).toHaveLength(1);
  });
});

// permission-modes-plan.md Task 5/8 (permission-modes.md §5.3, §5.4): the `permission_mode_changed`
// row's markup, tested the same way `hook_settled`'s own markup immediately above is.
describe("permission_mode_changed row's markup (permission-modes-plan.md Task 5/8, permission-modes.md §5.3/§5.4)", () => {
  function modeItem(pending: boolean): ChatItem {
    return { kind: "permission_mode_changed", from: "ask", to: "plan", pending };
  }

  function tree(item: ChatItem) {
    return TranscriptList({ items: [item], imageContext: NO_IMAGES, diffContext: NO_DIFFS, onWatch: () => undefined });
  }

  it("renders one META listitem carrying data-chat-kind and a data-pending attribute", () => {
    const [row] = collectByAttr(tree(modeItem(false)), "data-chat-kind").filter((props) => props["data-chat-kind"] === "permission_mode_changed");
    expect(row).toBeDefined();
    expect(row?.["data-pending"]).toBe(false);
  });

  it("data-pending reflects the item's own pending flag", () => {
    const [row] = collectByAttr(tree(modeItem(true)), "data-chat-kind").filter((props) => props["data-chat-kind"] === "permission_mode_changed");
    expect(row?.["data-pending"]).toBe(true);
  });
});

// auto-mode-plan.md Task 9 (auto-mode.md §8.6 item 6): the per-card "ran unasked" tag, tested the
// same markup-walking way `permission_mode_changed`'s own row immediately above is.
describe("the tool card's \"ran unasked\" tag (auto-mode-plan.md Task 9)", () => {
  function toolItem(ranUnaskedInAuto: boolean): ToolItem {
    return { ...runningCard(), card: { ...runningCard().card, ranUnaskedInAuto } };
  }

  function tree(item: ChatItem) {
    return TranscriptList({ items: [item], imageContext: NO_IMAGES, diffContext: NO_DIFFS, onWatch: () => undefined });
  }

  it("renders the fixed steel tag when the card ran unasked", () => {
    const [row] = collectByAttr(tree(toolItem(true)), "data-ran-unasked-auto");
    expect(row).toBeDefined();
  });

  it("renders no tag at all when the card did not run unasked", () => {
    const rows = collectByAttr(tree(toolItem(false)), "data-ran-unasked-auto");
    expect(rows).toHaveLength(0);
  });
});
