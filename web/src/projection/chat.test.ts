import { describe, expect, it } from "vitest";

import { HIDDEN_JOURNAL_COUNT, SHOWN_JOURNAL_COUNT, ChatLog } from "./chat";
import { sanitize } from "./sanitize";
import { JOURNAL_KINDS } from "../wire/generated/kinds";
import type { ChildOutcome } from "../wire/generated/ChildOutcome";
import type { Event } from "../wire/generated/Event";
import type { EventBody } from "../wire/generated/EventBody";
import type { FileChange } from "../wire/generated/FileChange";
import type { HookDecision } from "../wire/generated/HookDecision";
import type { HookHandlerId } from "../wire/generated/HookHandlerId";
import type { HookOutcome } from "../wire/generated/HookOutcome";
import type { HookPoint } from "../wire/generated/HookPoint";
import type { McpFingerprint } from "../wire/generated/McpFingerprint";
import type { McpStatus } from "../wire/generated/McpStatus";
import type { McpToolDigest } from "../wire/generated/McpToolDigest";
import type { ObjectId } from "../wire/generated/ObjectId";
import type { PermissionMode } from "../wire/generated/PermissionMode";
import type { Seq } from "../wire/generated/Seq";
import type { SessionId } from "../wire/generated/SessionId";
import type { StepId } from "../wire/generated/StepId";
import type { ToolCallId } from "../wire/generated/ToolCallId";
import type { ToolCallRef } from "../wire/generated/ToolCallRef";
import type { ToolOutcome } from "../wire/generated/ToolOutcome";
import type { UserOrigin } from "../wire/generated/UserOrigin";
import type { VcsStatus } from "../wire/generated/VcsStatus";

// ---------------------------------------------------------------------------------------
// Fixture builders -- minimal, valid wire shapes; `seq`/`at` are irrelevant to every test
// below except the census one, so they default to 0.
// ---------------------------------------------------------------------------------------

/** Every item now carries the seq rail's coordinate (U3, `ChatItem`'s own `seq` doc), and the
 * shape assertions below all predate it: they assert what a projection PRODUCES -- kinds,
 * fields, order, in-place resolution -- and each one would otherwise have to restate a
 * coordinate it is not about. So they compare against seq-stripped copies, and the coordinate
 * itself is asserted on its own terms in "the seq rail's coordinate" block at the end of this
 * file, where a wrong seq fails one focused test instead of thirty diffuse ones.
 *
 * `delete` on a fresh shallow copy, not a destructuring rest: `ChatItem` is a union, and the
 * copy is only ever handed to `toEqual`, so a `Record<string, unknown>` is the honest type for
 * it -- narrowing it back to a seq-less `ChatItem` variant would be a type-level claim this
 * helper does not need to make.
 *
 * The same goes for a `user` row's `turn` (T1c: the turn that message opened): every `userMessage`
 * fixture below sits at turn 0, none of these shape assertions is about it, and it is asserted on
 * its own terms in "a human message knows the turn it opened" at the end of this file. */
function bare(log: ChatLog): Record<string, unknown>[] {
  return log.items().map((item) => {
    const copy: Record<string, unknown> = { ...item };
    delete copy.seq;
    if (copy.kind === "user") {
      // Only a `user` row's `turn` is the stamp this helper is about: `turn_note` and
      // `workspace_snapshotted` carry their own, as a real field their tests assert on.
      delete copy.turn;
    }
    return copy;
  });
}

/** Every item's `seq`, in transcript order -- `undefined` for the client-authored rows no
 * journal event backs (a pending echo, a reducer's notice). */
function seqs(log: ChatLog): (number | undefined)[] {
  return log.items().map((item) => item.seq);
}

function step(turn: number, s: number): StepId {
  return { turn: turn as never, step: s };
}

function call(id: string, name: string, args: unknown = {}): ToolCallRef {
  return { id: id as ToolCallId, slot: 0, name, args };
}

function evt(body: EventBody, seqNum = 0, atMs = 0): Event {
  return { seq: seqNum as never, session: "s1" as SessionId, at: atMs as never, body };
}

function preamble(toolCount: number, seqNum = 0): Event {
  return evt(
    { surface: { type: "preamble", system_prompt: "sys" as never, tools: Array.from({ length: toolCount }, () => ({ name: "t", description: "", input_schema: {} })) } },
    seqNum,
  );
}

function userMessage(origin: UserOrigin, text: string, seqNum = 0, s: StepId = step(0, 0)): Event {
  return evt({ surface: { type: "user_message", step: s, slot: 0, origin, content: [{ type: "text", text }] } }, seqNum);
}

function assistantMessage(
  s: StepId,
  text: string,
  calls: ToolCallRef[] = [],
  thinking = "",
  seqNum = 0,
  atMs = 0,
): Event {
  const content = [
    ...(thinking.length > 0 ? [{ type: "thinking" as const, text: thinking, signature: null }] : []),
    ...(text.length > 0 ? [{ type: "text" as const, text }] : []),
  ];
  return evt(
    { surface: { type: "assistant_message", step: s, content, calls, stop_reason: "end_turn", source_deltas: [] } },
    seqNum,
    atMs,
  );
}

function toolResult(callId: string, s: StepId, outcome: ToolOutcome, seqNum = 0, atMs = 0): Event {
  return evt({ surface: { type: "tool_result", call: callId as ToolCallId, step: s, slot: 0, outcome } }, seqNum, atMs);
}

/** `JournalEvent::ToolCallDispatched` -- hidden from the chat view (no `ChatItem` renders for
 * it) but the anchor `ToolCard.durationMs` derives its duration from; `name`/`args` are
 * irrelevant to every duration/index test below, so they default to a fixed placeholder. */
function toolCallDispatched(callId: string, s: StepId, seqNum = 0, atMs = 0): Event {
  return evt(
    { journal: { type: "tool_call_dispatched", call: callId as ToolCallId, step: s, slot: 0, name: "bash", args: {} } },
    seqNum,
    atMs,
  );
}

/** `JournalEvent::TodoUpdated` (todo-plan.md Task 7, docs/design/todo.md §6.2) -- hidden from
 * the chat view exactly like `toolCallDispatched` above (no `ChatItem` renders for it): the
 * transcript already shows the tool card for the `todo` call, so a second item would render the
 * list twice. `todos` defaults to one pending item, irrelevant to the "pushes nothing" test
 * below (the point is that NO item appears, regardless of what the list contains). */
function todoUpdated(callId: string, todos: { content: string; status: "pending" | "in_progress" | "completed" | "cancelled" }[] = [{ content: "a", status: "pending" }], seqNum = 0): Event {
  return evt({ journal: { type: "todo_updated", call: callId as ToolCallId, todos } }, seqNum);
}

/** `JournalEvent::ChildSpawned` (subagents-plan.md Task 10, subagents.md §10.1 item 1) --
 * `child`/`call` are the wire's only two fields (no `description`: that comes from the `task`
 * call's own args, stashed at dispatch time). */
function childSpawned(callId: string, child: string, seqNum = 0): Event {
  return evt({ journal: { type: "child_spawned", child: child as SessionId, call: callId as ToolCallId } }, seqNum);
}

/** `JournalEvent::ChildSettled` (subagents-plan.md Task 10, subagents.md §10.1 item 2) -- carries
 * no `call`, only the child's own id and how it settled. */
function childSettled(child: string, outcome: ChildOutcome, seqNum = 0): Event {
  return evt({ journal: { type: "child_settled", child: child as SessionId, outcome } }, seqNum);
}

/** `JournalEvent::ChildDetached` (concurrent-turns-plan.md Task 6, concurrent-turns.md §8.2) --
 * `child`/`call` are the wire's only two fields, the same shape `ChildSpawned` has. */
function childDetached(callId: string, child: string, seqNum = 0): Event {
  return evt({ journal: { type: "child_detached", child: child as SessionId, call: callId as ToolCallId } }, seqNum);
}

function shadow(seqNum = 0): Event {
  return evt(
    {
      surface: {
        type: "shadow",
        op: { replace: { range: { from: step(0, 0), through: step(0, 0) } } } as never,
        replacement: { as: "user", content: [{ type: "text", text: "summary" }] } as never,
        cause: { cause: "pruning", nodes_pruned: 3 },
      },
    },
    seqNum,
  );
}

function turnEnded(turn: number, reason: "aborted" | "completed", seqNum = 0): Event {
  return evt({ journal: { type: "turn_ended", turn: turn as never, reason } }, seqNum);
}

function streamDeltaText(s: StepId, text: string, seqNum = 0): Event {
  return evt({ journal: { type: "stream_delta", step: s, block: 0, delta: { type: "text", text } } }, seqNum);
}

function streamDeltaThinking(s: StepId, text: string, seqNum = 0): Event {
  return evt({ journal: { type: "stream_delta", step: s, block: 0, delta: { type: "thinking", text } } }, seqNum);
}

function streamDeltaToolArgs(s: StepId, seqNum = 0): Event {
  return evt(
    { journal: { type: "stream_delta", step: s, block: 0, delta: { type: "tool_args", call: "c1" as ToolCallId, json_fragment: "{" } } },
    seqNum,
  );
}

function requestStarted(s: StepId, seqNum = 0): Event {
  return evt({ journal: { type: "request_started", step: s, model: "m", prefix_digest: "d", params_digest: "d" } }, seqNum);
}

function requestFailed(s: StepId, message: string, seqNum = 0, recovery: "abort" | "retry" = "abort"): Event {
  return evt(
    {
      journal: {
        type: "request_failed",
        step: s,
        error: { class: "timeout", recovery, message, retry_after_ms: null, source: { source: "harness" } },
      },
    },
    seqNum,
  );
}

function metric(seqNum = 0): Event {
  return evt({ journal: { type: "metric", sample: { metric: "cache_prefix", hit: true, prefix_digest: "d", break_reason: null } } }, seqNum);
}

function objectId(hex: string): ObjectId {
  return hex as ObjectId;
}

function fileChange(path: string, added: number | null, removed: number | null): FileChange {
  return { path, previous_path: null, status: "modified", added, removed };
}

function workspaceSnapshotted(turnNum: number, status: VcsStatus, files: FileChange[] = [], seqNum = 0): Event {
  return evt(
    {
      journal: {
        type: "workspace_snapshotted",
        turn: turnNum as never,
        status,
        files,
        truncated: false,
        omitted_files: 0,
      },
    },
    seqNum,
  );
}

function fingerprint(hex: string): McpFingerprint {
  return hex as McpFingerprint;
}

function toolDigest(name: string, fingerprintHex: string): McpToolDigest {
  return { name, fingerprint: fingerprint(fingerprintHex) };
}

/** `JournalEvent::McpServerObserved` (mcp-plan.md Task 15, mcp.md §5.3/§8.3) -- `observed`/
 * `pinned` default to a fixed 64-hex fingerprint pair that is EQUAL (`pinned === observed`, the
 * "approved and unchanged" case) unless a test overrides one of them, and `tools` defaults to
 * empty (every non-`Ready` status carries none, per `McpToolDigest`'s own doc). */
function mcpServerObserved(
  server: string,
  status: McpStatus,
  observed: McpFingerprint = fingerprint("a".repeat(64)),
  pinned: McpFingerprint | null = fingerprint("a".repeat(64)),
  tools: McpToolDigest[] = [],
  seqNum = 0,
): Event {
  return evt({ journal: { type: "mcp_server_observed", server, status, observed, pinned, tools } }, seqNum);
}

function handlerId(raw: string): HookHandlerId {
  return raw as HookHandlerId;
}

/** `JournalEvent::HookInvoked` (hooks-plan.md Task 9, hooks.md §7.1) -- hidden from the chat view
 * exactly like `toolCallDispatched`/`skillIndexed` above (no `ChatItem` renders for it): the
 * paired `HookSettled` says everything it says, once the handler answers. `turn`/`point`/
 * `matcher` are irrelevant to the "pushes nothing" test below, so they default to fixed
 * placeholders. */
function hookInvoked(handler: string, seqNum = 0): Event {
  return evt(
    { journal: { type: "hook_invoked", turn: 0 as never, point: "pre_tool_use" as HookPoint, handler: handlerId(handler), matcher: "*" } },
    seqNum,
  );
}

/** `JournalEvent::HookSettled` (hooks-plan.md Task 9, hooks.md §7.1) -- `outcome`/`decision`
 * default to the silent-allow case (`Exited { code: 0 }` / `NoOpinion`), the same "the common case
 * is the default" convention `mcpServerObserved`'s own defaults follow; `stderrSummary` defaults
 * to empty, the honest "nothing was said" case. */
function hookSettled(
  handler: string,
  outcome: HookOutcome = { outcome: "exited", code: 0 },
  decision: HookDecision = "no_opinion",
  stderrSummary = "",
  seqNum = 0,
): Event {
  return evt(
    {
      journal: {
        type: "hook_settled",
        turn: 0 as never,
        point: "pre_tool_use" as HookPoint,
        handler: handlerId(handler),
        outcome,
        decision,
        exit_code: outcome.outcome === "exited" ? outcome.code : null,
        stderr_summary: stderrSummary,
        updated_input_ignored: false,
        duration_ms: 5,
      },
    },
    seqNum,
  );
}

/** `JournalEvent::PermissionModeChanged` (permission-modes-plan.md Task 5/8, permission-modes.md
 * §5.3, §5.4) -- `pending` defaults to `false`, the ordinary between-turns case. */
function permissionModeChanged(from: PermissionMode, to: PermissionMode, pending = false, seqNum = 0): Event {
  return evt({ journal: { type: "permission_mode_changed", from, to, pending } }, seqNum);
}

/** `JournalEvent::ApprovalRequested` -- hidden from the chat view, but auto-mode-plan.md Task
 * 9's own correction half for the "ran unasked" tag (a bash call that still had to ask).
 * `summary`/`policy` are irrelevant to every test below, so they default to fixed placeholders. */
function approvalRequested(callId: string, seqNum = 0): Event {
  return evt({ journal: { type: "approval_requested", call: callId as ToolCallId, summary: "run it", policy: "ask" } }, seqNum);
}

describe("ChatLog.pushEvent -- a canned turn burst", () => {
  it("test 1: yields user text, assistant text, and cards in declared order", () => {
    const log = new ChatLog();
    log.pushEvent(preamble(2, 0));
    log.pushEvent(userMessage("human", "hello", 1));
    log.pushEvent(assistantMessage(step(0, 0), "sure, let me check", [call("c1", "bash"), call("c2", "read")], "", 2));

    expect(bare(log)).toEqual([
      { kind: "session_start", tools: 2 },
      { kind: "user", text: "hello", echo: "confirmed", images: [] },
      { kind: "assistant", thinking: "", text: "sure, let me check", images: [] },
      {
        kind: "tool",
        card: {
          call: "c1",
          step: step(0, 0), slot: 0,
          name: "bash",
          summary: "",
          state: { kind: "running" },
          index: 1,
          durationMs: null,
          exitCode: null,
          child: null,
          ranUnaskedInAuto: false,
        },
      },
      {
        kind: "tool",
        card: {
          call: "c2",
          step: step(0, 0), slot: 0,
          name: "read",
          summary: "",
          state: { kind: "running" },
          index: 2,
          durationMs: null,
          exitCode: null,
          child: null,
          ranUnaskedInAuto: false,
        },
      },
    ]);
  });
});

describe("tool-card resolution", () => {
  it("test 2: a ToolResult flips exactly that card and no other, including when two cards share a name", () => {
    const log = new ChatLog();
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "bash"), call("c2", "bash")], "", 0));
    log.pushEvent(toolResult("c1", step(0, 0), { status: "ok", content: [{ type: "text", text: "done" }] }, 1));

    const items = log.items();
    expect(items[0]).toMatchObject({ kind: "tool", card: { call: "c1", state: { kind: "ok" } } });
    expect(items[1]).toMatchObject({ kind: "tool", card: { call: "c2", state: { kind: "running" } } });
  });

  it("test 3: a ToolResult for an undeclared call becomes a notice, not a dropped frame", () => {
    const log = new ChatLog();
    log.pushEvent(toolResult("ghost", step(0, 0), { status: "ok", content: [] }));
    expect(bare(log)).toEqual([{ kind: "notice", text: "tool result for undeclared call ghost" }]);
  });

  it("test 4: failed and synthetic results render their message and reason", () => {
    const log = new ChatLog();
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "bash"), call("c2", "bash")], "", 0));
    log.pushEvent(toolResult("c1", step(0, 0), { status: "failed", class: "tool_failure", message: "boom" }, 1));
    log.pushEvent(toolResult("c2", step(0, 0), { status: "synthetic", reason: "denied", message: "policy denied it" }, 2));

    const items = log.items();
    expect(items[0]).toMatchObject({ card: { state: { kind: "failed", message: "boom" } } });
    expect(items[1]).toMatchObject({ card: { state: { kind: "skipped", reason: "denied", message: "policy denied it" } } });
  });
});

// ---------------------------------------------------------------------------------------
// Tool-card stat line (ui-redesign-mockups/ClaudeDark.dc.html's "01 — bash" eyebrow / "✓ exit 0
// · 2m21s" status): the per-turn index, the honestly-derived duration, and the exit-code field
// that stays `null` because nothing on the wire genuinely carries one.
// ---------------------------------------------------------------------------------------

describe("tool-card index (per-turn, dispatch order)", () => {
  it("increments in declared order within one AssistantMessage's calls", () => {
    const log = new ChatLog();
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "bash"), call("c2", "read"), call("c3", "grep")]));

    const items = log.items();
    expect(items.map((i) => (i.kind === "tool" ? i.card.index : undefined))).toEqual([1, 2, 3]);
  });

  it("keeps counting across a second step of the SAME turn", () => {
    const log = new ChatLog();
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "bash"), call("c2", "read")], "", 0));
    log.pushEvent(toolResult("c1", step(0, 0), { status: "ok", content: [] }, 1));
    log.pushEvent(toolResult("c2", step(0, 0), { status: "ok", content: [] }, 2));
    log.pushEvent(assistantMessage(step(0, 1), "", [call("c3", "bash")], "", 3));

    const items = log.items();
    const indices = items.map((i) => (i.kind === "tool" ? i.card.index : undefined)).filter((i) => i !== undefined);
    expect(indices).toEqual([1, 2, 3]);
  });

  it("resets to 1 at the first call of a NEW turn", () => {
    const log = new ChatLog();
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "bash"), call("c2", "bash")], "", 0));
    log.pushEvent(assistantMessage(step(1, 0), "", [call("c3", "bash")], "", 1));

    const items = log.items();
    const indices = items.map((i) => (i.kind === "tool" ? i.card.index : undefined)).filter((i) => i !== undefined);
    expect(indices).toEqual([1, 2, 1]);
  });
});

describe("tool-card duration (envelope timestamps, ToolCallDispatched -> ToolResult)", () => {
  it("derives durationMs from the two events' own envelope `at`, not a client clock", () => {
    const log = new ChatLog();
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "bash")], "", 0));
    log.pushEvent(toolCallDispatched("c1", step(0, 0), 1, 5));
    log.pushEvent(toolResult("c1", step(0, 0), { status: "ok", content: [] }, 2, 141_005));

    const items = log.items();
    // 141_005 - 5 = 141_000ms -- `formatDuration(141_000)` is the mockup's own "2m21s" figure.
    expect(items[0]).toMatchObject({ card: { durationMs: 141_000 } });
  });

  it("is null while the card is still running -- never a fabricated 0", () => {
    const log = new ChatLog();
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "bash")], "", 0, 1_000));
    log.pushEvent(toolCallDispatched("c1", step(0, 0), 1, 1_005));

    expect(log.items()[0]).toMatchObject({ card: { durationMs: null } });
  });

  it("is null when ToolCallDispatched was never seen -- a genuinely missing timestamp, not zeroed", () => {
    const log = new ChatLog();
    // No `toolCallDispatched` event at all here -- e.g. a session resumed from a point after the
    // dispatch already happened, so this log never saw it.
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "bash")], "", 0, 1_000));
    log.pushEvent(toolResult("c1", step(0, 0), { status: "ok", content: [] }, 1, 5_000));

    expect(log.items()[0]).toMatchObject({ card: { durationMs: null } });
  });

  it("consumes the dispatch timestamp -- a second call with the same id does not reuse a stale entry", () => {
    const log = new ChatLog();
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "bash")], "", 0, 0));
    log.pushEvent(toolCallDispatched("c1", step(0, 0), 1, 100));
    log.pushEvent(toolResult("c1", step(0, 0), { status: "ok", content: [] }, 2, 300));
    expect(log.items()[0]).toMatchObject({ card: { durationMs: 200 } });

    // A second, unrelated call also named "c1" (e.g. after a compaction reused an id space) must
    // not silently pick up an already-consumed dispatch timestamp.
    log.pushEvent(assistantMessage(step(0, 1), "", [call("c1", "bash")], "", 3, 1_000));
    log.pushEvent(toolResult("c1", step(0, 1), { status: "ok", content: [] }, 4, 1_500));
    expect(log.items()[1]).toMatchObject({ card: { durationMs: null } });
  });
});

describe("tool-card exit code (honesty: absent unless the wire genuinely carries one)", () => {
  it("is null for an Ok outcome -- ToolOutcome::Ok has no structured exit-code field", () => {
    const log = new ChatLog();
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "bash")], "", 0));
    log.pushEvent(toolResult("c1", step(0, 0), { status: "ok", content: [{ type: "text", text: "o\n[exit 0]" }] }, 1));
    // Even though the tool's OWN text embeds "[exit 0]", exitCode stays null: this function does
    // not text-mine the bash convention.
    expect(log.items()[0]).toMatchObject({ card: { exitCode: null } });
  });

  it("is null for a Failed outcome -- ToolOutcome::Failed carries a class + message, no exit code", () => {
    const log = new ChatLog();
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "bash")], "", 0));
    log.pushEvent(toolResult("c1", step(0, 0), { status: "failed", class: "tool_failure", message: "boom" }, 1));
    expect(log.items()[0]).toMatchObject({ card: { exitCode: null } });
  });

  it("is null for a Synthetic outcome -- a call that never ran has no exit code to report", () => {
    const log = new ChatLog();
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "bash")], "", 0));
    log.pushEvent(toolResult("c1", step(0, 0), { status: "synthetic", reason: "denied", message: "policy denied it" }, 1));
    expect(log.items()[0]).toMatchObject({ card: { exitCode: null } });
  });

  it.each([0, 1, 7])("uses recorded exit %i even when stdout lies and the result is delayed", (code) => {
    const log = new ChatLog();
    const id = "c1" as ToolCallId;
    log.pushEvent(assistantMessage(step(0, 0), "", [call(id, "bash")], "", 0));
    log.pushEvent(toolCallDispatched(id, step(0, 0), 1, 1));
    log.pushEvent(evt({ journal: { type: "approval_requested", call: id, summary: "cmd", policy: "ask" } }, 2, 10));
    expect(log.items()[0]).toMatchObject({ card: { waitingApproval: true, durationMs: null } });
    log.pushEvent(evt({ journal: { type: "approval_decided", call: id, decision: "allow_once" } }, 3, 15010));
    expect(log.items()[0]).toMatchObject({ card: { waitingApproval: false, durationMs: null } });
    log.pushEvent(evt({ journal: { type: "tool_call_finished", call: id, started_at: 15011, duration_ms: 83, process: { kind: "exited", code } } }, 4, 20000));
    log.pushEvent(toolResult(id, step(0, 0), { status: "ok", content: [{ type: "text", text: code === 0 ? "[exit 7]" : "[exit 0]" }] }, 5, 20000));
    expect(log.items()[0]).toMatchObject({ card: { approvalMs: 15000, durationMs: 83, exitCode: code, state: { kind: code ? "failed" : "ok" } } });
  });
});

describe("notice dedup (Fix 2a: a still-provider-less daemon must not stack one identical notice per send)", () => {
  it("appending a notice whose text equals the current last item's text does nothing", () => {
    const log = new ChatLog();
    log.push({ kind: "notice", text: "no provider is configured" });
    log.push({ kind: "notice", text: "no provider is configured" });
    log.push({ kind: "notice", text: "no provider is configured" });
    expect(bare(log)).toEqual([{ kind: "notice", text: "no provider is configured" }]);
  });

  it("a DIFFERENT notice text still appends normally", () => {
    const log = new ChatLog();
    log.push({ kind: "notice", text: "no provider is configured" });
    log.push({ kind: "notice", text: "still checking…" });
    expect(bare(log)).toEqual([
      { kind: "notice", text: "no provider is configured" },
      { kind: "notice", text: "still checking…" },
    ]);
  });

  it("the same text appends again once a DIFFERENT item has intervened -- this is tail dedup, not a permanent ban on the text", () => {
    const log = new ChatLog();
    log.push({ kind: "notice", text: "no provider is configured" });
    log.push({ kind: "notice", text: "still checking…" });
    log.push({ kind: "notice", text: "no provider is configured" });
    expect(bare(log)).toEqual([
      { kind: "notice", text: "no provider is configured" },
      { kind: "notice", text: "still checking…" },
      { kind: "notice", text: "no provider is configured" },
    ]);
  });

  it("a warning with the same text as the last notice is NOT deduped -- scoped to notice/notice only", () => {
    const log = new ChatLog();
    log.push({ kind: "notice", text: "same text" });
    log.push({ kind: "warning", text: "same text" });
    expect(bare(log)).toEqual([
      { kind: "notice", text: "same text" },
      { kind: "warning", text: "same text" },
    ]);
  });
});

describe("streaming", () => {
  it("test 5: Delta::ToolArgs changes nothing", () => {
    const log = new ChatLog();
    log.pushEvent(requestStarted(step(0, 0), 0));
    log.pushEvent(streamDeltaToolArgs(step(0, 0), 1));
    expect(bare(log)).toEqual([{ kind: "streaming", step: step(0, 0), thinking: "", text: "" }]);
  });

  it("test 6: RequestFailed removes the streaming item WHOLE and leaves a warning", () => {
    const log = new ChatLog();
    log.pushEvent(requestStarted(step(0, 0), 0));
    log.pushEvent(streamDeltaText(step(0, 0), "partial", 1));
    log.pushEvent(requestFailed(step(0, 0), "timed out", 2));

    expect(bare(log)).toEqual([{ kind: "warning", text: "request failed: timed out" }]);
  });

  it("freezes only real partial output on Stop without a verification anchor", () => {
    const log = new ChatLog();
    log.pushEvent(requestStarted(step(0, 0), 1));
    log.pushEvent(turnEnded(0, "aborted", 2));
    log.pushEvent(requestStarted(step(1, 0), 3));
    log.pushEvent(streamDeltaThinking(step(1, 0), "plan", 4));
    log.pushEvent(streamDeltaText(step(1, 0), "unfinished", 5));
    log.pushEvent(turnEnded(1, "aborted", 6));
    expect(bare(log)).toEqual([
      { kind: "turn_note", turn: 0, reason: "aborted" },
      { kind: "assistant", partial: true, text: "unfinished", thinking: "plan", images: [] },
      { kind: "turn_note", turn: 1, reason: "aborted" },
    ]);
    expect(seqs(log)).toEqual([2, 3, 6]);
  });

  it("accumulates text and thinking deltas in place, growing the same item", () => {
    const log = new ChatLog();
    log.pushEvent(streamDeltaThinking(step(0, 0), "hm", 0));
    log.pushEvent(streamDeltaText(step(0, 0), "he", 1));
    log.pushEvent(streamDeltaText(step(0, 0), "llo", 2));
    expect(bare(log)).toEqual([{ kind: "streaming", step: step(0, 0), thinking: "hm", text: "hello" }]);
  });

  it("test 11: replay equivalence -- deltas plus the AssistantMessage equal the AssistantMessage alone", () => {
    const withDeltas = new ChatLog();
    withDeltas.pushEvent(requestStarted(step(0, 0), 0));
    withDeltas.pushEvent(streamDeltaThinking(step(0, 0), "thinking", 1));
    withDeltas.pushEvent(streamDeltaText(step(0, 0), "final", 2));
    withDeltas.pushEvent(assistantMessage(step(0, 0), "final", [], "thinking", 3));

    const messageOnly = new ChatLog();
    messageOnly.pushEvent(assistantMessage(step(0, 0), "final", [], "thinking", 0));

    expect(withDeltas.items()).toEqual(messageOnly.items());
  });
});

describe("echo reconciliation", () => {
  it("test 7a: the OLDEST pending echo whose text matches is the one confirmed", () => {
    const log = new ChatLog();
    log.pushPendingEcho("same text");
    log.pushPendingEcho("same text");
    log.pushEvent(userMessage("human", "same text"));

    expect(bare(log)).toEqual([
      { kind: "user", text: "same text", echo: "confirmed", images: [] },
      { kind: "user", text: "same text", echo: "pending", images: [] },
    ]);
  });

  it("test 7b: a steer's echo reconciles by TEXT, even though it is not the oldest pending one", () => {
    const log = new ChatLog();
    log.pushPendingEcho("running turn's own submit"); // older, still pending -- never touched
    log.pushPendingEcho("the steer line");
    log.pushEvent(userMessage("steer", "the steer line"));

    expect(bare(log)).toEqual([
      { kind: "user", text: "running turn's own submit", echo: "pending", images: [] },
      { kind: "user", text: "the steer line", echo: "confirmed", images: [] },
    ]);
  });

  it("test 7c: a refused steer fails the echo matching its OWN text, not the oldest", () => {
    const log = new ChatLog();
    log.pushPendingEcho("running turn's own submit");
    log.pushPendingEcho("the steer line");
    const found = log.failPendingEchoMatching("the steer line");

    expect(found).toBe(true);
    expect(bare(log)).toEqual([
      { kind: "user", text: "running turn's own submit", echo: "pending", images: [] },
      { kind: "user", text: "the steer line", echo: "failed", images: [] },
    ]);
  });

  it("test 7d: the in-flight submit's reply being an error fails the OLDEST pending echo", () => {
    const log = new ChatLog();
    log.pushPendingEcho("first");
    log.pushPendingEcho("second");
    log.failOldestPendingEcho();
    expect(log.items()[0]).toMatchObject({ text: "first", echo: "failed" });
    expect(log.items()[1]).toMatchObject({ text: "second", echo: "pending" });
  });

  it("test 7e: fail-all-on-disconnect fails EVERY pending echo, none left implying delivery", () => {
    const log = new ChatLog();
    log.pushPendingEcho("a");
    log.pushPendingEcho("b");
    log.failAllPendingEchoes();
    expect(log.items().every((i) => i.kind === "user" && i.echo === "failed")).toBe(true);
    expect(log.hasPendingEchoes()).toBe(false);
  });

  it("an unmatched confirming UserMessage appends normally rather than duplicating a pending echo", () => {
    const log = new ChatLog();
    log.pushPendingEcho("mine");
    log.pushEvent(userMessage("human", "someone else's message"));
    expect(bare(log)).toEqual([
      { kind: "user", text: "mine", echo: "pending", images: [] },
      { kind: "user", text: "someone else's message", echo: "confirmed", images: [] },
    ]);
  });

  it("the porting hazard: removeStreaming shifts pending-echo indices so a later resolve targets the right item", () => {
    const log = new ChatLog();
    log.pushPendingEcho("echo"); // index 0
    log.pushEvent(requestStarted(step(0, 0), 0)); // index 1 -- will be removed
    log.pushEvent(requestFailed(step(0, 0), "boom", 1)); // removes index 1, adds a warning at 1
    log.pushEvent(userMessage("human", "echo", 2)); // must still resolve index 0, not a stale index
    expect(bare(log)).toEqual([
      { kind: "user", text: "echo", echo: "confirmed", images: [] },
      { kind: "warning", text: "request failed: boom" },
    ]);
  });

  // web-client-plan.md coordinator addendum item 11 (batch W8): the Composer bug this pins --
  // `ui/Composer.tsx` used to clear its draft unconditionally on Enter, even when the
  // submission was refused and nothing reached the wire. `tailIsPendingEcho` is the signal
  // `ui/App.tsx`'s `handleSubmit` reads to decide whether to clear; these tests pin the SIGNAL
  // itself (layer 1, no DOM -- Global Constraint 23/spec §10.1) so a mutation to it fails here
  // rather than only being catchable by a Playwright assertion on a live textarea.
  describe("tailIsPendingEcho -- the composer's accept/refuse signal (coordinator addendum item 11)", () => {
    it("is true right after an ordinary submit's pending echo", () => {
      const log = new ChatLog();
      log.pushPendingEcho("hello");
      expect(log.tailIsPendingEcho("hello")).toBe(true);
    });

    it("is true for the FIRST queued line (queuing pushes a pending echo too)", () => {
      const log = new ChatLog();
      log.pushPendingEcho("first queued line");
      expect(log.tailIsPendingEcho("first queued line")).toBe(true);
    });

    it("is false when a SECOND queue attempt is refused with a notice instead of an echo", () => {
      const log = new ChatLog();
      log.pushPendingEcho("first queued line"); // accepted
      log.push({ kind: "notice", text: "a line is already queued — wait for the in-flight request (one turn at a time, v1)" });
      expect(log.tailIsPendingEcho("second line that got refused")).toBe(false);
    });

    it("is false when nothing was pushed at all (refused before any chat mutation)", () => {
      const log = new ChatLog();
      expect(log.tailIsPendingEcho("never sent")).toBe(false);
    });

    it("does NOT fall back to an older still-pending echo the way mostRecentEchoState would", () => {
      // The exact bug `mostRecentEchoState()` alone would produce: a refusal notice sits on
      // top of an OLDER pending echo (the first queued line) -- `mostRecentEchoState()` scans
      // past the notice and reports "pending" (true-ish), which would wrongly tell the
      // composer the SECOND, refused submission was accepted. `tailIsPendingEcho` must report
      // `false` for the second text because the TAIL item is the notice, not a matching echo.
      const log = new ChatLog();
      log.pushPendingEcho("first queued line");
      log.push({ kind: "notice", text: "a line is already queued — wait for the in-flight request (one turn at a time, v1)" });
      expect(log.mostRecentEchoState()).toBe("pending"); // sanity: the OLD API still says this
      expect(log.tailIsPendingEcho("second line that got refused")).toBe(false);
    });

    it("is false when the tail echo is pending but for DIFFERENT text (never confuses two drafts)", () => {
      const log = new ChatLog();
      log.pushPendingEcho("actual text sent");
      expect(log.tailIsPendingEcho("a different draft")).toBe(false);
    });
  });
});

describe("Shadow", () => {
  it("test 9: renders as a one-line notice; the shadowed item stays exactly where it was", () => {
    const log = new ChatLog();
    log.pushEvent(userMessage("human", "keep me", 0));
    log.pushEvent(shadow(1));
    expect(bare(log)).toEqual([
      { kind: "user", text: "keep me", echo: "confirmed", images: [] },
      { kind: "compacted", cause: { cause: "pruning", nodes_pruned: 3 }, strategy: "prune" },
    ]);
  });
});

// ---------------------------------------------------------------------------------------
// compaction-plan.md Task 12 (compaction.md §9.1 items 3/4): the "compacting" in-progress state
// derived from `CompactionStarted`/`CompactionCompleted`/`CompactionRejected`, and the
// `compacted` row's own `strategy` field, derived off the `Shadow`'s `cause` at projection time.
// ---------------------------------------------------------------------------------------

function compactionStarted(seqNum = 0, strategy: "prune" | "summarize" = "summarize"): Event {
  return evt(
    {
      journal: {
        type: "compaction_started",
        range: { from: step(0, 0), through: step(0, 5) },
        strategy,
      },
    },
    seqNum,
  );
}

function compactionCompleted(shadowSeq: number, seqNum = 0): Event {
  return evt({ journal: { type: "compaction_completed", shadow: shadowSeq as never } }, seqNum);
}

function compactionRejected(reason: string, seqNum = 0): Event {
  return evt({ journal: { type: "compaction_rejected", reason } }, seqNum);
}

function shadowSummary(tokensBefore: number, tokensAfter: number, seqNum = 0): Event {
  return evt(
    {
      surface: {
        type: "shadow",
        op: { replace: { range: { from: step(0, 0), through: step(0, 5) } } } as never,
        replacement: { as: "user", content: [{ type: "text", text: "summary" }] } as never,
        cause: { cause: "summary", model: "claude-x", tokens_before: tokensBefore, tokens_after: tokensAfter },
      },
    },
    seqNum,
  );
}

/** A `Shadow` carrying `ShadowCause::Pruning` with a caller-chosen `nodes_pruned` -- the batch
 * total, per that cause's own doc (`crates/events/src/surface.rs`), not a per-shadow count.
 * `shadow()` above hardcodes `nodes_pruned: 3`; this lets the grouping tests below drive a
 * multi-shadow batch whose every shadow carries the SAME total. */
function shadowPruning(nodesPruned: number, seqNum = 0): Event {
  return evt(
    {
      surface: {
        type: "shadow",
        op: { supersede: { target: { seq: seqNum as never, lane: "results", slot: 0 } } } as never,
        replacement: { as: "tool_result", content: [{ type: "text", text: "(evicted)" }] } as never,
        cause: { cause: "pruning", nodes_pruned: nodesPruned },
      },
    },
    seqNum,
  );
}

/** A `Shadow` carrying the pre-existing, unrelated mid-turn `ShadowCause::OversizedOutput`
 * eviction cause -- never a compaction pass, never foldable. */
function shadowOversizedOutput(seqNum = 0): Event {
  return evt(
    {
      surface: {
        type: "shadow",
        op: { supersede: { target: { seq: seqNum as never, lane: "results", slot: 0 } } } as never,
        replacement: { as: "tool_result", content: [{ type: "text", text: "(evicted)" }] } as never,
        cause: { cause: "oversized_output", path: "/tmp/evicted.txt", bytes: 5000, tokens: 900 },
      },
    },
    seqNum,
  );
}

describe("the compacting state (compaction.md §9.1 item 3, compaction-plan.md Task 12)", () => {
  it("a CompactionStarted with no matching terminator yields the compacting item", () => {
    const log = new ChatLog();
    log.pushEvent(compactionStarted(0));
    expect(bare(log)).toEqual([{ kind: "compacting" }]);
  });

  it("a later CompactionCompleted clears it, pushing nothing new of its own -- the Shadow already landed its own row", () => {
    const log = new ChatLog();
    log.pushEvent(compactionStarted(0));
    log.pushEvent(shadowSummary(1200, 400, 1));
    log.pushEvent(compactionCompleted(1, 2));
    expect(bare(log)).toEqual([
      { kind: "compacted", cause: { cause: "summary", model: "claude-x", tokens_before: 1200, tokens_after: 400 }, strategy: "summarize" },
    ]);
  });

  it("a CompactionRejected clears the compacting item to a REASON, not to nothing", () => {
    const log = new ChatLog();
    log.pushEvent(compactionStarted(0));
    log.pushEvent(compactionRejected("net reclamation too small", 1));
    expect(bare(log)).toEqual([{ kind: "warning", text: "compaction rejected: net reclamation too small" }]);
  });

  it("removeCompacting shifts pending-echo indices, mirroring removeStreaming's own porting hazard fix", () => {
    const log = new ChatLog();
    log.pushEvent(userMessage("human", "before", 0));
    log.pushPendingEcho("still pending");
    log.pushEvent(compactionStarted(1));
    log.pushEvent(compactionCompleted(2, 2));
    // The pending echo (pushed after "before" but before the compacting item was removed) must
    // still resolve to the RIGHT item -- if the index were not shifted, this would corrupt a
    // later `setEcho` call silently.
    expect(log.tailIsPendingEcho("still pending")).toBe(true);
  });
});

describe("the compacted row's strategy field (compaction-plan.md Task 12)", () => {
  it("a pruning cause carries strategy 'prune' and no token delta -- the honesty rule at field granularity", () => {
    const log = new ChatLog();
    log.pushEvent(shadow(0));
    const item = log.items()[0];
    expect(item).toMatchObject({ kind: "compacted", strategy: "prune" });
    expect(item && "cause" in item ? item.cause : undefined).toEqual({ cause: "pruning", nodes_pruned: 3 });
    // A pruning cause has no `tokens_before`/`tokens_after` fields at all -- `0 -> 0` would be a
    // lie (Global Constraint 10), so the honest shape is their total absence, not a zeroed pair.
    expect(item && "cause" in item ? item.cause : undefined).not.toHaveProperty("tokens_before");
    expect(item && "cause" in item ? item.cause : undefined).not.toHaveProperty("tokens_after");
  });

  it("a summary cause carries strategy 'summarize' and the tokens_before -> tokens_after delta", () => {
    const log = new ChatLog();
    log.pushEvent(shadowSummary(1200, 400, 0));
    expect(bare(log)[0]).toEqual({
      kind: "compacted",
      cause: { cause: "summary", model: "claude-x", tokens_before: 1200, tokens_after: 400 },
      strategy: "summarize",
    });
  });

  it("an oversized_output cause (pre-existing eviction, unrelated to compaction) carries strategy null", () => {
    const log = new ChatLog();
    log.pushEvent(
      evt(
        {
          surface: {
            type: "shadow",
            op: { supersede: { target: { seq: 1 as never, lane: "results", slot: 0 } } } as never,
            replacement: { as: "tool_result", content: [{ type: "text", text: "preview" }] } as never,
            cause: { cause: "oversized_output", path: "/tmp/evicted.txt", bytes: 5000, tokens: 900 },
          },
        },
        0,
      ),
    );
    expect(log.items()[0]).toMatchObject({ kind: "compacted", strategy: null });
  });
});

// ---------------------------------------------------------------------------------------
// Defect fix, 2026-09-02 (compaction.md §5.2's bracket invariant): a compaction pass that
// supersedes N tool outputs used to render N identical "compacted" items, one per `Shadow` --
// every prune `Shadow` in a batch carries `ShadowCause.Pruning`'s `nodes_pruned` as the BATCH
// TOTAL (that field's own doc), so N shadows all said the same number. A person must see ONE
// item per PASS. Mirrors `crates/tui/src/chat.rs`'s identical grouping tests.
// ---------------------------------------------------------------------------------------
describe("compaction pass grouping -- one compacted item per pass, not per Shadow", () => {
  it("a prune pass with three shadows folds into exactly ONE compacted item, carrying the batch total (not the shadow count)", () => {
    const log = new ChatLog();
    log.pushEvent(compactionStarted(0, "prune"));
    log.pushEvent(shadowPruning(9, 1));
    log.pushEvent(shadowPruning(9, 2));
    log.pushEvent(shadowPruning(9, 3));
    log.pushEvent(compactionCompleted(3, 4));
    expect(bare(log)).toEqual([{ kind: "compacted", cause: { cause: "pruning", nodes_pruned: 9 }, strategy: "prune" }]);
  });

  it("a summarize pass folds to one item carrying the token delta", () => {
    const log = new ChatLog();
    log.pushEvent(compactionStarted(0, "summarize"));
    log.pushEvent(shadowSummary(1200, 400, 1));
    log.pushEvent(compactionCompleted(1, 2));
    expect(bare(log)).toEqual([
      { kind: "compacted", cause: { cause: "summary", model: "claude-x", tokens_before: 1200, tokens_after: 400 }, strategy: "summarize" },
    ]);
  });

  it("two consecutive passes yield two separate compacted items, not one merged across both", () => {
    const log = new ChatLog();
    log.pushEvent(compactionStarted(0, "prune"));
    log.pushEvent(shadowPruning(3, 1));
    log.pushEvent(shadowPruning(3, 2));
    log.pushEvent(compactionCompleted(2, 3));

    log.pushEvent(compactionStarted(4, "prune"));
    log.pushEvent(shadowPruning(5, 5));
    log.pushEvent(compactionCompleted(5, 6));

    expect(bare(log)).toEqual([
      { kind: "compacted", cause: { cause: "pruning", nodes_pruned: 3 }, strategy: "prune" },
      { kind: "compacted", cause: { cause: "pruning", nodes_pruned: 5 }, strategy: "prune" },
    ]);
  });

  it("a size-eviction (OversizedOutput) shadow outside any pass is unchanged -- one item per shadow, never folded", () => {
    const log = new ChatLog();
    log.pushEvent(shadowOversizedOutput(0));
    log.pushEvent(shadowOversizedOutput(1));
    expect(bare(log)).toEqual([
      { kind: "compacted", cause: { cause: "oversized_output", path: "/tmp/evicted.txt", bytes: 5000, tokens: 900 }, strategy: null },
      { kind: "compacted", cause: { cause: "oversized_output", path: "/tmp/evicted.txt", bytes: 5000, tokens: 900 }, strategy: null },
    ]);
  });

  it("an OversizedOutput shadow arriving WHILE a pass's bracket is open is still not folded into that pass's own item", () => {
    const log = new ChatLog();
    log.pushEvent(compactionStarted(0, "prune"));
    log.pushEvent(shadowPruning(2, 1));
    log.pushEvent(shadowOversizedOutput(2));
    log.pushEvent(compactionCompleted(2, 3));
    expect(bare(log)).toEqual([
      { kind: "compacted", cause: { cause: "pruning", nodes_pruned: 2 }, strategy: "prune" },
      { kind: "compacted", cause: { cause: "oversized_output", path: "/tmp/evicted.txt", bytes: 5000, tokens: 900 }, strategy: null },
    ]);
  });
});

describe("hidden journal events", () => {
  it("a TurnEnded with reason Completed is silent; a non-Completed reason renders a turn_note", () => {
    const log = new ChatLog();
    log.pushEvent(turnEnded(0, "completed", 0));
    expect(bare(log)).toEqual([]);
    log.pushEvent(turnEnded(0, "aborted", 1));
    expect(bare(log)).toEqual([{ kind: "turn_note", turn: 0, reason: "aborted" }]);
  });

  it("Metric and other bookkeeping kinds are hidden entirely", () => {
    const log = new ChatLog();
    log.pushEvent(metric());
    expect(bare(log)).toEqual([]);
  });
});

// ---------------------------------------------------------------------------------------
// `WorkspaceSnapshotted` (Task 11, diffs.md §3.2/§3.4/§4.2/§6.1 item 1). Required test 1: the
// projection maps every `VcsStatus` variant to a distinct rendered state. Required test 2: a
// turn with `files: []` and `Captured` projects the "no file changes" state, not an absent
// item. A third case below (not in the numbered list, but named by the module doc's own
// `aggregateOf` contract) proves the aggregate is Option-aware: a binary file's `None` never
// reads as a lied-about `0`.
// ---------------------------------------------------------------------------------------

describe("WorkspaceSnapshotted projection (Task 11, diffs.md §3.2/§6.1 item 1)", () => {
  it("test: every VcsStatus variant projects to a distinct, distinguishable workspace_snapshotted item", () => {
    const statuses: VcsStatus[] = [
      { status: "captured", root: "/repo", base: objectId("a".repeat(40)), head: objectId("b".repeat(40)) },
      { status: "no_repository" },
      { status: "git_unavailable", detail: "git: command not found" },
      { status: "timeout", stage: "head" },
      { status: "failed", stage: "manifest", detail: "fatal: bad object" },
    ];

    const rendered = statuses.map((status, i) => {
      const log = new ChatLog();
      log.pushEvent(workspaceSnapshotted(0, status, [fileChange("src/a.rs", 1, 0)], i));
      return log.items()[0];
    });

    // Every item actually carries its own distinct status through unchanged (the projection
    // does not collapse any two of the five into the same rendered shape).
    for (const [i, item] of rendered.entries()) {
      expect(item).toMatchObject({ kind: "workspace_snapshotted", status: statuses[i] });
    }
    const distinctStatusTags = new Set(rendered.map((item) => (item?.kind === "workspace_snapshotted" ? item.status.status : undefined)));
    expect(distinctStatusTags.size).toBe(5);
  });

  it("test: files: [] and Captured projects the 'no file changes' state -- a present item, not an absent one", () => {
    const log = new ChatLog();
    const captured: VcsStatus = { status: "captured", root: "/repo", base: objectId("a".repeat(40)), head: objectId("b".repeat(40)) };
    log.pushEvent(workspaceSnapshotted(2, captured, []));

    expect(log.length()).toBe(1);
    expect(bare(log)).toEqual([
      {
        kind: "workspace_snapshotted",
        turn: 2,
        status: captured,
        files: [],
        truncated: false,
        omitted_files: 0,
        added: 0,
        removed: 0,
      },
    ]);
  });

  it("the aggregate is Option-aware: a binary file's None never reads as 0, and a wholly-binary manifest aggregates to null", () => {
    const log = new ChatLog();
    const captured: VcsStatus = { status: "captured", root: "/repo", base: objectId("a".repeat(40)), head: objectId("b".repeat(40)) };
    // One text file (+3/-1) plus one binary file (None/None, per FileChange's own doc: "git
    // --numstat reports `-`, and reporting `0` would be a lie") -- the binary file contributes
    // nothing to the sum, it does not zero it out.
    log.pushEvent(workspaceSnapshotted(0, captured, [fileChange("a.txt", 3, 1), fileChange("image.png", null, null)]));
    expect(log.items()[0]).toMatchObject({ added: 3, removed: 1 });

    const allBinary = new ChatLog();
    allBinary.pushEvent(workspaceSnapshotted(0, captured, [fileChange("image.png", null, null), fileChange("photo.jpg", null, null)]));
    // Every file's count is unknown -- the aggregate is an honest `null`, never a lied-about `0`.
    expect(allBinary.items()[0]).toMatchObject({ added: null, removed: null });
  });

  it("a non-Captured status carries files: [] with a zero aggregate, and is still a present item", () => {
    const log = new ChatLog();
    log.pushEvent(workspaceSnapshotted(5, { status: "no_repository" }));
    expect(bare(log)).toEqual([
      {
        kind: "workspace_snapshotted",
        turn: 5,
        status: { status: "no_repository" },
        files: [],
        truncated: false,
        omitted_files: 0,
        added: 0,
        removed: 0,
      },
    ]);
  });
});

// ---------------------------------------------------------------------------------------
// `McpServerObserved` (mcp-plan.md Task 15, mcp.md §5.3/§8.3). Required test 1: the projection
// maps every `McpStatus` variant to a distinct rendered state. Required test 2: a `pinned !=
// observed` event renders the definition-changed line (a `pinned == observed` one does not).
// Required test 3: the sanitizer fires on a `detail` carrying U+202E -- proven directly against
// the raw field this projection carries through, the same "no DOM, no renderer" layer-1
// discipline `WorkspaceSnapshotted`'s own tests above already establish.
// ---------------------------------------------------------------------------------------

describe("McpServerObserved projection (mcp-plan.md Task 15, mcp.md §5.3/§8.3)", () => {
  it("test: every McpStatus variant projects to a distinct, distinguishable mcp_server_observed item", () => {
    const statuses: McpStatus[] = [
      { status: "ready", tools: 3, server_name: "acme-server", server_version: "1.2.0" },
      { status: "not_configured" },
      { status: "disabled", reason: "HEPH_ACME_TOKEN is unset" },
      { status: "not_approved", fingerprint: fingerprint("f".repeat(64)) },
      { status: "unreachable", detail: "connection refused" },
      { status: "handshake_failed", detail: "initialize timed out mid-frame" },
      { status: "unsupported_transport", detail: "text/event-stream" },
      { status: "protocol_error", detail: "response was not valid JSON-RPC" },
      { status: "timeout", stage: "spawn" },
    ];

    const rendered = statuses.map((status, i) => {
      const log = new ChatLog();
      log.pushEvent(mcpServerObserved("acme", status, fingerprint("a".repeat(64)), fingerprint("a".repeat(64)), [], i));
      return log.items()[0];
    });

    // Every item carries its own distinct status through unchanged -- the projection does not
    // collapse any two of the nine into the same rendered shape.
    for (const [i, item] of rendered.entries()) {
      expect(item).toMatchObject({ kind: "mcp_server_observed", server: "acme", status: statuses[i] });
    }
    const distinctStatusTags = new Set(rendered.map((item) => (item?.kind === "mcp_server_observed" ? item.status.status : undefined)));
    expect(distinctStatusTags.size).toBe(9);
  });

  it("pinned differing from observed sets definitionChanged true", () => {
    const status: McpStatus = { status: "ready", tools: 1, server_name: "acme-server", server_version: "1.0.0" };
    const log = new ChatLog();
    log.pushEvent(mcpServerObserved("acme", status, fingerprint("a".repeat(64)), fingerprint("b".repeat(64))));
    expect(log.items()[0]).toMatchObject({ kind: "mcp_server_observed", definitionChanged: true });
  });

  it("pinned equal to observed leaves definitionChanged false -- approved and unchanged is honest silence", () => {
    const status: McpStatus = { status: "ready", tools: 1, server_name: "acme-server", server_version: "1.0.0" };
    const log = new ChatLog();
    log.pushEvent(mcpServerObserved("acme", status, fingerprint("a".repeat(64)), fingerprint("a".repeat(64))));
    expect(log.items()[0]).toMatchObject({ kind: "mcp_server_observed", definitionChanged: false });
  });

  it("pinned: null (never approved) also leaves definitionChanged false -- NotApproved's own status already says that", () => {
    const status: McpStatus = { status: "not_approved", fingerprint: fingerprint("a".repeat(64)) };
    const log = new ChatLog();
    log.pushEvent(mcpServerObserved("acme", status, fingerprint("a".repeat(64)), null));
    expect(log.items()[0]).toMatchObject({ kind: "mcp_server_observed", definitionChanged: false });
  });

  it("carries tool names through, extracted from the McpToolDigest array, never the fingerprint or a schema", () => {
    const status: McpStatus = { status: "ready", tools: 2, server_name: "acme-server", server_version: "1.0.0" };
    const log = new ChatLog();
    log.pushEvent(
      mcpServerObserved(
        "acme",
        status,
        fingerprint("a".repeat(64)),
        fingerprint("a".repeat(64)),
        [toolDigest("search", "c".repeat(64)), toolDigest("fetch", "d".repeat(64))],
      ),
    );
    expect(log.items()[0]).toMatchObject({ kind: "mcp_server_observed", toolNames: ["search", "fetch"] });
  });

  it("the sanitizer fires on a detail carrying U+202E, a bidi override", () => {
    const status: McpStatus = { status: "unreachable", detail: `connection refused ‮gpj.exe` };
    const log = new ChatLog();
    log.pushEvent(mcpServerObserved("acme", status));
    const item = log.items()[0];
    expect(item).toMatchObject({ kind: "mcp_server_observed", status });
    const detail = item?.kind === "mcp_server_observed" && item.status.status === "unreachable" ? item.status.detail : "";
    expect(sanitize(detail, "strict").flags.bidi).toBe(true);
  });
});

describe("HookInvoked / HookSettled projection (hooks-plan.md Task 9, hooks.md §7.1/§7.3)", () => {
  it("hook_invoked pushes nothing -- the paired hook_settled says everything it says", () => {
    const log = new ChatLog();
    log.pushEvent(hookInvoked("user:PreToolUse:0:0"));
    expect(log.items()).toEqual([]);
  });

  it("every HookOutcome variant projects to a distinct, distinguishable hook_settled item", () => {
    const outcomes: HookOutcome[] = [
      { outcome: "exited", code: 0 },
      { outcome: "missing_binary" },
      { outcome: "spawn_failed" },
      { outcome: "timed_out" },
      { outcome: "detached" },
    ];

    const rendered = outcomes.map((outcome, i) => {
      const log = new ChatLog();
      log.pushEvent(hookSettled("user:PreToolUse:0:0", outcome, "no_opinion", "", i));
      return log.items()[0];
    });

    for (const [i, item] of rendered.entries()) {
      expect(item).toMatchObject({ kind: "hook_settled", outcome: outcomes[i] });
    }
    const distinctOutcomeTags = new Set(rendered.map((item) => (item?.kind === "hook_settled" ? item.outcome.outcome : undefined)));
    expect(distinctOutcomeTags.size).toBe(5);
  });

  it("every HookDecision variant projects to a distinct, distinguishable hook_settled item", () => {
    const decisions: HookDecision[] = ["no_opinion", "ask", "deny", "context", "halt", "unparseable"];
    const exited: HookOutcome = { outcome: "exited", code: 0 };

    const rendered = decisions.map((decision, i) => {
      const log = new ChatLog();
      log.pushEvent(hookSettled("user:PreToolUse:0:0", exited, decision, "", i));
      return log.items()[0];
    });

    for (const [i, item] of rendered.entries()) {
      expect(item).toMatchObject({ kind: "hook_settled", decision: decisions[i] });
    }
    const distinctDecisions = new Set(rendered.map((item) => (item?.kind === "hook_settled" ? item.decision : undefined)));
    expect(distinctDecisions.size).toBe(6);
  });

  it("carries handler and reason (HookSettled.stderr_summary) through verbatim, never collapsed here", () => {
    const log = new ChatLog();
    log.pushEvent(hookSettled("user:PreToolUse:0:0", { outcome: "exited", code: 2 }, "deny", "blocked: writes to .env are not allowed"));
    expect(log.items()[0]).toMatchObject({
      kind: "hook_settled",
      handler: "user:PreToolUse:0:0",
      reason: "blocked: writes to .env are not allowed",
    });
  });
});

describe("PermissionModeChanged projection (permission-modes-plan.md Task 5/8, permission-modes.md §5.3/§5.4)", () => {
  it("an ordinary (non-pending) mode change pushes its own row directly, from/to carried verbatim", () => {
    const log = new ChatLog();
    log.pushEvent(permissionModeChanged("ask", "plan"));
    expect(bare(log)).toEqual([{ kind: "permission_mode_changed", from: "ask", to: "plan", pending: false }]);
  });

  it("both directions (ask -> plan, plan -> ask) project to distinct rows", () => {
    const askToPlan = new ChatLog();
    askToPlan.pushEvent(permissionModeChanged("ask", "plan"));
    expect(askToPlan.items()[0]).toMatchObject({ from: "ask", to: "plan" });

    const planToAsk = new ChatLog();
    planToAsk.pushEvent(permissionModeChanged("plan", "ask"));
    expect(planToAsk.items()[0]).toMatchObject({ from: "plan", to: "ask" });
  });

  it("a pending: true event starts the row with pending true, and its pending: false twin resolves the SAME row rather than pushing a second one (spec §5.3's 'collapses to one row')", () => {
    const log = new ChatLog();
    log.pushEvent(permissionModeChanged("ask", "plan", true, 0));
    expect(bare(log)).toEqual([{ kind: "permission_mode_changed", from: "ask", to: "plan", pending: true }]);

    log.pushEvent(permissionModeChanged("ask", "plan", false, 1));
    expect(bare(log)).toEqual([{ kind: "permission_mode_changed", from: "ask", to: "plan", pending: false }]);
  });

  it("a pending: false event with nothing outstanding pushes its own row (no phantom join)", () => {
    const log = new ChatLog();
    log.pushEvent(permissionModeChanged("plan", "ask", false, 0));
    expect(bare(log)).toEqual([{ kind: "permission_mode_changed", from: "plan", to: "ask", pending: false }]);
  });

  it("other chat activity between the pending request and its twin does not stop the join (reverse scan, mirroring findCompacting)", () => {
    const log = new ChatLog();
    log.pushEvent(preamble(1, 0));
    log.pushEvent(permissionModeChanged("ask", "plan", true, 1));
    log.pushEvent(userMessage("human", "hello", 2));
    log.pushEvent(permissionModeChanged("ask", "plan", false, 3));

    const modeItems = log.items().filter((item) => item.kind === "permission_mode_changed");
    expect(modeItems).toHaveLength(1);
    expect(modeItems[0]).toMatchObject({ pending: false });
  });
});

describe("the per-card \"ran unasked\" tag (auto-mode-plan.md Task 9, auto-mode.md §8.6)", () => {
  it("bash_in_auto_without_approval_is_tagged", () => {
    const log = new ChatLog("auto");
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "bash")], "", 0));
    log.pushEvent(toolCallDispatched("c1", step(0, 0), 1));
    expect(log.items()[0]).toMatchObject({ card: { ranUnaskedInAuto: true } });
  });

  it("bash_in_ask_is_not_tagged", () => {
    const log = new ChatLog("ask");
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "bash")], "", 0));
    log.pushEvent(toolCallDispatched("c1", step(0, 0), 1));
    expect(log.items()[0]).toMatchObject({ card: { ranUnaskedInAuto: false } });
  });

  it("bash_in_auto_with_approval_is_not_tagged", () => {
    // The sandbox unenforced: Auto's own bash call still had to ask -- `ToolCallDispatched`
    // fires first regardless (`crates/core/src/step.rs`'s per-call flush precedes
    // `orchestrator::gate`), tentatively tagging the card, and the `ApprovalRequested` that
    // follows for the SAME call corrects it back to `false`.
    const log = new ChatLog("auto");
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "bash")], "", 0));
    log.pushEvent(toolCallDispatched("c1", step(0, 0), 1));
    expect(log.items()[0]).toMatchObject({ card: { ranUnaskedInAuto: true } });
    log.pushEvent(approvalRequested("c1", 2));
    expect(log.items()[0]).toMatchObject({ card: { ranUnaskedInAuto: false } });
  });

  it("pending_auto_does_not_tag_the_current_turn", () => {
    // GC 17 (mode captured at turn start): a `pending: true` change requested mid-turn is not IN
    // FORCE yet, so a bash call dispatched before its matching `pending: false` twin lands must
    // not be tagged -- the fold only advances `currentMode` on `pending: false` (chat.ts's own
    // `permission_mode_changed` case doc).
    const log = new ChatLog("ask");
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "bash")], "", 0));
    log.pushEvent(permissionModeChanged("ask", "auto", true, 1));
    log.pushEvent(toolCallDispatched("c1", step(0, 0), 2));
    expect(log.items()[0]).toMatchObject({ card: { ranUnaskedInAuto: false } });
  });
});

describe("test 8: the JournalEvent census", () => {
  // diffs-plan.md Task 11: `WorkspaceSnapshotted` is the 30th `JournalEvent` variant
  // (`JournalEvent::VARIANTS` 29 -> 30, diffs.md §4.2) and an EIGHTH non-hidden arm -- 30 - 8 = 22
  // hidden. compaction-plan.md Task 12 (compaction.md §9.1 item 3) then moves
  // `compaction_started`/`compaction_rejected` from "hidden" to "shown" -- a NINTH and TENTH
  // non-hidden arm, 30 - 10 = 20 hidden (JOURNAL_TABLE's own header comment has the full
  // accounting for both moves). todo-plan.md Task 1 adds `todo_updated` as an ELEVENTH hidden
  // entry (`JournalEvent::VARIANTS` 30 -> 31, todo.md §6.2, §7) -- 31 - 10 = 21 hidden, 10 shown.
  // skills-plan.md Task 7 (docs/design/skills.md §8.2, §9) adds `skill_indexed` and
  // `skill_expanded` as a TWELFTH and THIRTEENTH hidden entry (`JournalEvent::VARIANTS`
  // 31 -> 33) -- 33 - 10 = 23 hidden, 10 shown. subagents-plan.md Task 10 (subagents.md §10.1)
  // flips `child_spawned`/`child_settled` from "hidden" to "shown" -- `JournalEvent::VARIANTS`
  // stays 33 (both variants were already reserved), so this is a pure 2-count shift:
  // 23 - 2 = 21 hidden, 10 + 2 = 12 shown. mcp-plan.md Task 15 (mcp.md §5.3, §8.3) adds
  // `mcp_server_observed` as a FOURTEENTH non-hidden arm (`JournalEvent::VARIANTS` 33 -> 34) --
  // 21 hidden unchanged, 12 + 1 = 13 shown. hooks-plan.md Task 9 (hooks.md §7.3) adds
  // `hook_invoked` as a TWENTY-SECOND hidden entry and `hook_settled` as a FOURTEENTH non-hidden
  // arm (`JournalEvent::VARIANTS` 34 -> 36) -- 22 hidden, 14 shown. permission-modes-plan.md
  // Task 5/8 (permission-modes.md §5.3, §5.4, review 1's ruling "event shown in the web
  // transcript") adds `permission_mode_changed` as a FIFTEENTH non-hidden arm
  // (`JournalEvent::VARIANTS` 36 -> 37) -- 22 hidden (unchanged), 15 shown.
  // concurrent-turns-plan.md Task 7 (concurrent-turns.md §8.2, §9.1 item 3) adds `child_detached`
  // as a SIXTEENTH non-hidden arm (`JournalEvent::VARIANTS` 37 -> 38) -- 22 hidden (unchanged),
  // 16 shown. Moving retry_scheduled into Trace leaves 23 hidden and 15 shown.
  it("JOURNAL_KINDS has 38 entries and this module's own table matches it exactly, 23 hidden", () => {
    expect(JOURNAL_KINDS.length).toBe(38);
    expect(HIDDEN_JOURNAL_COUNT).toBe(23);
    expect(SHOWN_JOURNAL_COUNT).toBe(15);
    expect(HIDDEN_JOURNAL_COUNT + SHOWN_JOURNAL_COUNT).toBe(JOURNAL_KINDS.length);
  });
});

// ---------------------------------------------------------------------------------------
// subagents-plan.md Task 10 (subagents.md §10.1): `ChildSpawned` attaches to the existing `task`
// tool card by its `call` id -- never a second `ChatItem` -- and `ChildSettled` updates that same
// row's dot. Layer 1 only (no DOM, Global Constraint 13): what these tests assert is the
// PROJECTION's own state (`ChatItem`/`ToolCard.child`), not any rendering of it.
// ---------------------------------------------------------------------------------------

describe("child_spawned / child_settled -- the task tool card's child row (subagents.md §10.1)", () => {
  it("attaches to the existing task tool card by call id, pushing NO new item (no orphan)", () => {
    const log = new ChatLog();
    log.pushEvent(
      assistantMessage(
        step(0, 0),
        "",
        [call("c1", "task", { description: "audit the repo for dead code", prompt: "..." }), call("c2", "bash")],
        "",
        0,
      ),
    );
    const before = log.length();

    log.pushEvent(childSpawned("c1", "s-child-1", 1));

    expect(log.length()).toBe(before); // no orphan ChatItem -- same item count as before.
    const items = log.items();
    expect(items[0]).toMatchObject({
      kind: "tool",
      card: { call: "c1", child: { session: "s-child-1", description: "audit the repo for dead code", status: "running" } },
    });
    // The OTHER card (a plain `bash` call, never spawned) is untouched.
    expect(items[1]).toMatchObject({ kind: "tool", card: { call: "c2", child: null } });
  });

  it("a call matching no tool card degrades to a standalone notice, not a throw (subagents.md §13 Q10)", () => {
    const log = new ChatLog();
    expect(() => log.pushEvent(childSpawned("ghost", "s-child-1"))).not.toThrow();
    expect(bare(log)).toEqual([{ kind: "notice", text: "child s-child-1 spawned by an unrecorded call ghost" }]);
  });

  it.each(["completed", "failed", "aborted"] as const)(
    "child_settled(%s) updates the matching card's dot to a distinct state",
    (outcome) => {
      const log = new ChatLog();
      log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "task", { description: "d", prompt: "p" })], "", 0));
      log.pushEvent(childSpawned("c1", "s-child-1", 1));

      log.pushEvent(childSettled("s-child-1", outcome, 2));

      expect(log.items()[0]).toMatchObject({ kind: "tool", card: { call: "c1", child: { session: "s-child-1", status: outcome } } });
    },
  );

  it("the three settled outcomes render three DISTINCT states, never collapsed to one", () => {
    const statuses = (["completed", "failed", "aborted"] as const).map((outcome) => {
      const log = new ChatLog();
      log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "task", { description: "d", prompt: "p" })], "", 0));
      log.pushEvent(childSpawned("c1", "s-child", 1));
      log.pushEvent(childSettled("s-child", outcome, 2));
      const item = log.items()[0];
      return item !== undefined && item.kind === "tool" ? item.card.child?.status : undefined;
    });
    expect(new Set(statuses).size).toBe(3);
  });

  it("child_settled with no matching card is a defensive no-op, not a throw", () => {
    const log = new ChatLog();
    expect(() => log.pushEvent(childSettled("s-ghost", "completed"))).not.toThrow();
    expect(bare(log)).toEqual([]);
  });

  it("a task call with no ChildSpawned yet carries child: null -- the row appears only once spawned", () => {
    const log = new ChatLog();
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "task", { description: "d", prompt: "p" })], "", 0));
    expect(log.items()[0]).toMatchObject({ kind: "tool", card: { call: "c1", child: null } });
  });

  it("a task call with no description in its args degrades to an honest empty string, never throws", () => {
    const log = new ChatLog();
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "task", { prompt: "p" })], "", 0));
    log.pushEvent(childSpawned("c1", "s-child-1", 1));
    expect(log.items()[0]).toMatchObject({ kind: "tool", card: { child: { description: "" } } });
  });
});

// concurrent-turns-plan.md Task 11 (concurrent-turns.md §9.1 item 3) REPLACES Task 7's own
// stand-in (a standalone `notice` row) with the real mechanism: `child_detached` joins the
// EXISTING `task` tool card by the child's own `SessionId` -- the same join `child_settled`
// above already uses -- and moves `card.child.status` from `"running"` to `"background"`,
// pushing NO new `ChatItem` (mirroring `child_spawned`/`child_settled`'s own "attach, don't
// push" shape one describe block up).
describe("child_detached -- moves the task card's own child row to background (concurrent-turns-plan.md Task 11)", () => {
  it("moves the matching card's child status from running to background, pushing NO new item", () => {
    const log = new ChatLog();
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "task", { description: "d", prompt: "p" })], "", 0));
    log.pushEvent(childSpawned("c1", "s-child-1", 1));
    const before = log.length();

    log.pushEvent(childDetached("c1", "s-child-1", 2));

    expect(log.length()).toBe(before); // no orphan ChatItem -- same item count as before.
    expect(log.items()[0]).toMatchObject({
      kind: "tool",
      card: { call: "c1", child: { session: "s-child-1", description: "d", status: "background" } },
    });
  });

  it("ChildSettled after ChildDetached still resolves the row to the real outcome -- background is not terminal", () => {
    const log = new ChatLog();
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "task", { description: "d", prompt: "p" })], "", 0));
    log.pushEvent(childSpawned("c1", "s-child-1", 1));
    log.pushEvent(childDetached("c1", "s-child-1", 2));
    expect(log.items()[0]).toMatchObject({ kind: "tool", card: { child: { status: "background" } } });

    log.pushEvent(childSettled("s-child-1", "completed", 3));

    expect(log.items()[0]).toMatchObject({ kind: "tool", card: { child: { status: "completed" } } });
  });

  it("a child detached with no matching card (the spawn this log never attached) is a defensive no-op, not a throw (subagents.md §13 Q10)", () => {
    const log = new ChatLog();
    expect(() => log.pushEvent(childDetached("ghost", "s-child-1"))).not.toThrow();
    expect(bare(log)).toEqual([]); // no notice, no orphan -- the same shape child_settled's own miss has.
  });
});

describe("todo_updated -- a named no-op (todo-plan.md Task 7, docs/design/todo.md §6.2)", () => {
  it("pushes no ChatItem: the item list is identical with and without a todo_updated event", () => {
    const withoutIt = new ChatLog();
    withoutIt.pushEvent(preamble(0, 0));
    withoutIt.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "todo")], "", 1));
    withoutIt.pushEvent(toolResult("c1", step(0, 0), { status: "ok", content: [{ type: "text", text: "todo list accepted" }] }, 2));

    const withIt = new ChatLog();
    withIt.pushEvent(preamble(0, 0));
    withIt.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "todo")], "", 1));
    // The mirror lands right after the ToolResult, exactly as `core`'s `append_batch` would
    // order it (todo-plan.md Task 4) -- irrelevant to this test, which only asserts that its
    // PRESENCE changes nothing.
    withIt.pushEvent(toolResult("c1", step(0, 0), { status: "ok", content: [{ type: "text", text: "todo list accepted" }] }, 2));
    withIt.pushEvent(todoUpdated("c1", [{ content: "write the tests", status: "pending" }], 3));

    expect(withIt.items()).toEqual(withoutIt.items());
    // The tool card is still there -- this event is a no-op, not a swallowed one.
    expect(withIt.items().some((i) => i.kind === "tool")).toBe(true);
  });

  it("is a bare no-op regardless of the list it carries -- an empty list, a full one, every status", () => {
    const log = new ChatLog();
    log.pushEvent(preamble(0, 0));
    const before = log.items();

    log.pushEvent(todoUpdated("c1", [], 1));
    log.pushEvent(
      todoUpdated(
        "c2",
        [
          { content: "a", status: "pending" },
          { content: "b", status: "in_progress" },
          { content: "c", status: "completed" },
          { content: "d", status: "cancelled" },
        ],
        2,
      ),
    );

    expect(log.items()).toEqual(before);
  });
});

// ---------------------------------------------------------------------------------------
// Task 16's own watermark (spec §4.6): `pushEvent` drops any event whose `seq` is not GREATER
// than the highest it has ever applied -- belt-and-braces idempotence under replay.
// ---------------------------------------------------------------------------------------

describe("the watermark (Task 16, spec §4.6)", () => {
  it("test: a duplicated event is dropped and the transcript is unchanged", () => {
    const log = new ChatLog();
    log.pushEvent(preamble(2, 0));
    log.pushEvent(userMessage("human", "hello", 1));
    const before = log.items();

    // The exact same event, re-delivered (a reattach's replay overlapping the tail, or a
    // hypothetical future duplicate emission) -- dropped, not re-applied.
    log.pushEvent(userMessage("human", "hello", 1));

    expect(log.items()).toEqual(before);
    expect(log.length()).toBe(2);
  });

  it("an event whose seq is BELOW the watermark (an out-of-order replay tail) is also dropped", () => {
    const log = new ChatLog();
    log.pushEvent(preamble(0, 5));
    log.pushEvent(userMessage("human", "later", 6));
    // seq 3 arriving after seq 6 was already applied -- strictly less than the watermark, still
    // dropped (the rule is "`seq` must be greater than the watermark," not merely "not equal").
    log.pushEvent(userMessage("human", "should not appear", 3));
    expect(bare(log)).toEqual([{ kind: "session_start", tools: 0 }, { kind: "user", text: "later", echo: "confirmed", images: [] }]);
  });

  it("test: applying the whole event log twice yields one transcript, item for item", () => {
    const log = new ChatLog();
    const wholeLog: Event[] = [
      preamble(1, 0),
      userMessage("human", "hello", 1),
      assistantMessage(step(0, 0), "hi there", [], "", 2),
      turnEnded(0, "completed", 3),
    ];

    for (const e of wholeLog) {
      log.pushEvent(e);
    }
    const onceApplied = log.items();

    // The SAME log, from the top, again -- exactly what a reattach whose `from_seq` undershoots
    // (or a second subscription replaying from genesis) would deliver.
    for (const e of wholeLog) {
      log.pushEvent(e);
    }

    expect(log.items()).toEqual(onceApplied);
  });

  it("an ordinary, strictly-increasing stream is unaffected by the watermark (no false positives)", () => {
    const log = new ChatLog();
    log.pushEvent(preamble(0, 0));
    log.pushEvent(userMessage("human", "one", 1));
    log.pushEvent(userMessage("human", "two", 2));
    expect(log.items().map((i) => (i.kind === "user" ? i.text : i.kind))).toEqual(["session_start", "one", "two"]);
  });
});

// ---------------------------------------------------------------------------------------
// The seq rail's coordinate (U3, docs/plans/ui-product-pass.md §Signature item 1) -- the field
// `ui/Transcript.tsx` renders as `data-seq` and as the tick's hover figure. Asserted here rather
// than in the shape tests above (see `bare`'s own doc): what matters is WHICH event's coordinate
// each row ends up with, and the rule -- "the event that put the item there, never a later one
// that only updated it in place" -- is what keeps the rail monotone against its own reading
// order.
// ---------------------------------------------------------------------------------------

describe("the seq rail's coordinate (U3)", () => {
  it("stamps each item with the seq of the event that produced it, in transcript order", () => {
    const log = new ChatLog();
    log.pushEvent(preamble(1, 4));
    log.pushEvent(userMessage("human", "hello", 5));
    log.pushEvent(assistantMessage(step(0, 0), "sure", [call("c1", "bash")], "", 6));

    // session_start, user, assistant, tool card -- the card is declared BY the assistant
    // message, so it honestly shares that event's coordinate rather than inventing one.
    expect(seqs(log)).toEqual([4, 5, 6, 6]);
  });

  it("is monotone non-decreasing down the transcript, which is the whole point of a rail", () => {
    const log = new ChatLog();
    log.pushEvent(preamble(0, 0));
    log.pushEvent(requestStarted(step(0, 0), 1));
    log.pushEvent(streamDeltaText(step(0, 0), "par", 2));
    log.pushEvent(assistantMessage(step(0, 0), "partial then whole", [call("c1", "bash")], "", 3));
    log.pushEvent(toolResult("c1", step(0, 0), { status: "ok", content: [{ type: "text", text: "done" }] }, 4));

    const observed = seqs(log).map((s) => s ?? -1);
    expect(observed).toEqual([...observed].sort((a, b) => a - b));
  });

  it("an item this client authored carries no coordinate at all -- absent, never a fabricated 0", () => {
    const log = new ChatLog();
    log.pushPendingEcho("typed but not yet sent");
    log.push({ kind: "notice", text: "not connected" });

    expect(seqs(log)).toEqual([undefined, undefined]);
    // Absent, not present-and-undefined-by-accident: `data-seq={item.seq}` must emit no
    // attribute for these rows (`ui/Transcript.tsx`), and a `0` would claim the Preamble's own
    // coordinate for a row the log has never seen.
    expect(log.items().map((i) => i.seq === undefined)).toEqual([true, true]);
  });

  it("a confirmed local echo adopts the UserMessage's seq -- the one restamp", () => {
    const log = new ChatLog();
    log.pushPendingEcho("hello");
    expect(seqs(log)).toEqual([undefined]);

    log.pushEvent(userMessage("human", "hello", 7));
    expect(seqs(log)).toEqual([7]);
  });

  it("a streamed reply keeps the coordinate where it BEGAN, not where the AssistantMessage landed", () => {
    const log = new ChatLog();
    log.pushEvent(requestStarted(step(0, 0), 2));
    log.pushEvent(streamDeltaText(step(0, 0), "hel", 3));
    expect(seqs(log)).toEqual([2]);

    log.pushEvent(assistantMessage(step(0, 0), "hello", [], "", 9));
    // Still 2: the row's position was created at 2, and the transcript never moved it.
    expect(seqs(log)).toEqual([2]);
  });

  it("resolving a tool card in place never restamps it", () => {
    const log = new ChatLog();
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "bash")], "", 1));
    log.pushEvent(toolResult("c1", step(0, 0), { status: "ok", content: [{ type: "text", text: "ok" }] }, 8));

    expect(seqs(log)).toEqual([1]);
    expect(log.items()[0]).toMatchObject({ kind: "tool", card: { state: { kind: "ok" } } });
  });

  it("a folded compaction pass keeps its first shadow's coordinate across every later shadow", () => {
    const log = new ChatLog();
    log.pushEvent(compactionStarted(1));
    log.pushEvent(shadow(2));
    log.pushEvent(shadow(3));
    log.pushEvent(shadow(4));
    log.pushEvent(compactionCompleted(4, 5));

    // One band, at the coordinate the fold started -- not three rows, and not slid forward to 4.
    expect(log.items()).toHaveLength(1);
    expect(seqs(log)).toEqual([2]);
  });

  it("survives the watermark: a re-delivered event neither duplicates a row nor changes its coordinate", () => {
    const log = new ChatLog();
    log.pushEvent(preamble(0, 3));
    log.pushEvent(userMessage("human", "hello", 4));
    const before = seqs(log);

    log.pushEvent(preamble(0, 3));
    log.pushEvent(userMessage("human", "hello", 4));

    expect(seqs(log)).toEqual(before);
    expect(seqs(log)).toEqual([3, 4]);
  });
});

// ---------------------------------------------------------------------------------------
// T1c (fork and rewind): a human message knows the turn it opened. "Fork from here" and "Rewind to
// here" cut the conversation BEFORE a turn, so the transcript's `user` row has to say which one.
// ---------------------------------------------------------------------------------------

/** The `turn` of the `user` row at `index`, or the word saying why there is none to read. */
function userTurn(log: ChatLog, index: number): number | undefined | "not a user row" {
  const item = log.items()[index];
  return item !== undefined && item.kind === "user" ? item.turn : "not a user row";
}

describe("a human message knows the turn it opened (T1c)", () => {
  it("a confirmed human message carries its UserMessage's own turn, including turn 0", () => {
    const log = new ChatLog();
    log.pushEvent(userMessage("human", "first", 1, step(0, 0)));
    log.pushEvent(userMessage("human", "second", 9, step(3, 0)));
    expect([userTurn(log, 0), userTurn(log, 1)]).toEqual([0, 3]);
  });

  it("the turn lands on the row a pending echo became, not only on a row pushed fresh", () => {
    const log = new ChatLog();
    log.pushPendingEcho("typed here");
    expect(userTurn(log, 0)).toBeUndefined();
    log.pushEvent(userMessage("human", "typed here", 5, step(2, 0)));
    expect(log.items()).toHaveLength(1);
    expect(log.items()[0]).toMatchObject({ kind: "user", echo: "confirmed", turn: 2 });
  });

  it("a pending or failed echo has no turn at all -- never a guessed 0", () => {
    const log = new ChatLog();
    log.pushPendingEcho("pending one");
    log.pushPendingEcho("failed one");
    log.failPendingEchoMatching("failed one");
    expect(log.items().map((item) => (item.kind === "user" ? item.echo : "not a user row"))).toEqual(["pending", "failed"]);
    expect([userTurn(log, 0), userTurn(log, 1)]).toEqual([undefined, undefined]);
  });

  it("a mid-turn steer opens no turn: it is folded into the same row kind, with no turn", () => {
    const log = new ChatLog();
    log.pushEvent(userMessage("steer", "actually, stop", 4, step(1, 2)));
    expect(log.items()[0]).toMatchObject({ kind: "user", echo: "confirmed" });
    expect(userTurn(log, 0)).toBeUndefined();
  });

  it("a skill, a follow-up and a synthetic message are origin notes and carry no turn", () => {
    const log = new ChatLog();
    log.pushEvent(userMessage("skill", "body", 1, step(0, 0)));
    log.pushEvent(userMessage("synthetic", "note", 2, step(0, 0)));
    log.pushEvent(userMessage("follow_up", "later", 3, step(0, 0)));
    expect(log.items().map((item) => item.kind)).toEqual(["origin_note", "origin_note", "origin_note"]);
    for (const item of log.items()) {
      expect("turn" in item).toBe(false);
    }
  });

  it("replaying a log yields the same turns (the stamp is a function of the events alone)", () => {
    const events = [userMessage("human", "a", 1, step(0, 0)), userMessage("human", "b", 2, step(1, 0))];
    const once = new ChatLog();
    const twice = new ChatLog();
    for (const event of events) {
      once.pushEvent(event);
    }
    for (const event of [...events, ...events]) {
      twice.pushEvent(event);
    }
    expect(twice.items()).toEqual(once.items());
  });
});

it("keeps Changes pending through TurnEnded until the matching snapshot arrives", () => {
  const log = new ChatLog();
  const turn = step(1, 0).turn;
  expect(log.awaitingSnapshot()).toBe(false);
  log.pushEvent(evt({ journal: { type: "turn_started", turn, trigger: "user_input" } }, 1));
  log.pushEvent(workspaceSnapshotted(0, { status: "no_repository" }, [], 2));
  expect(log.awaitingSnapshot()).toBe(true);
  log.pushEvent(turnEnded(1, "completed", 3));
  expect(log.awaitingSnapshot()).toBe(true);
  log.pushEvent(workspaceSnapshotted(1, { status: "no_repository" }, [], 4));
  expect(log.awaitingSnapshot()).toBe(false);
});

describe("routine request shaping", () => {
  const signature = "1 thinking block(s) dropped: no signature";
  const dialect = "2 thinking block(s) dropped: dialect does not support thinking";
  const missing = "1 image block(s) dropped: blob source had no bytes for the hash";

  it("keeps repeated thinking-only fallbacks out of the transcript", () => {
    const log = new ChatLog();
    [signature, dialect, signature + "; " + dialect, dialect].forEach((detail, seq) =>
      log.pushEvent(evt({ journal: { type: "recovery_applied", recovery: "fall_back", detail } }, seq)));
    expect(bare(log)).toEqual([]);
  });

  it("keeps automatic retries, rotation, fallback and compression out of the conversation", () => {
    const log = new ChatLog();
    log.pushEvent(requestFailed(step(0, 0), "temporary timeout", 0, "retry"));
    log.pushEvent(evt({ journal: { type: "retry_scheduled", attempt: 1, delay_ms: 1000, error: {
      class: "timeout", recovery: "retry", message: "temporary timeout", retry_after_ms: null, source: { source: "harness" },
    } } }, 1));
    (["rotate", "fall_back", "compress", "retry"] as const).forEach((recovery, i) =>
      log.pushEvent(evt({ journal: { type: "recovery_applied", recovery, detail: "provider failed" } }, i + 2)));
    expect(bare(log)).toEqual([]);
  });

  it("shows actionable information without mixing in provider diagnostics", () => {
    const log = new ChatLog();
    [missing, signature + "; " + missing, "eviction preview write to /tmp failed: error"].forEach((detail, seq) =>
      log.pushEvent(evt({ journal: { type: "recovery_applied", recovery: "fall_back", detail } }, seq)));
    log.pushEvent(evt({ journal: { type: "recovery_applied", recovery: "abort", detail: "Stop hook blocked" } }, 3));
    expect(bare(log)).toEqual([
      { kind: "warning", text: expect.stringContaining("images") },
      { kind: "warning", text: expect.stringContaining("images") },
      { kind: "warning", text: expect.stringContaining("preview") },
      { kind: "warning", text: "Stop hook blocked" },
    ]);
    expect(JSON.stringify(bare(log))).not.toContain("thinking block");
  });
});

describe("live workspace changes", () => {
  const s = step(1, 0);
  const start = evt({ journal: { type: "turn_started", turn: s.turn, trigger: "user_input" } }, 1);
  const dispatch = evt({ journal: { type: "tool_call_dispatched", call: "a" as ToolCallId, step: s,
    slot: 0, name: "edit", args: { path: "one.txt" } } }, 2);
  const comparison = (through: number, files: FileChange[] = []) =>
    ({ kind: "files" as const, through: through as Seq, files, omitted: 0 });

  it("never advertises a proposal, a rejected tool or an unsuccessful write", () => {
    for (const outcome of [
      { status: "synthetic" as const, reason: "denied" as const, message: "no" },
      { status: "failed" as const, class: "timeout" as const, message: "timeout" },
    ]) {
      const log = new ChatLog();
      log.pushEvent(start);
      log.pushEvent(dispatch);
      expect(log.liveChanges.current()).toBeNull();
      log.pushEvent(toolResult("a", s, outcome, 3));
      expect(log.liveChanges.current()).toBeNull();
    }
  });

  it("shows a confirmed edit immediately, protects it against stale comparisons, and allows reverts", () => {
    const log = new ChatLog();
    const live = log.liveChanges;
    log.pushEvent(start);
    log.pushEvent(dispatch);
    log.pushEvent(toolResult("a", s, { status: "ok", content: [] }, 3));
    expect(live.current()?.writes).toEqual(["one.txt"]);
    expect(live.observe(step(0, 0).turn, comparison(2))).toBe(false);
    expect(live.observe(s.turn, comparison(4))).toBe(false);
    expect(live.observe(s.turn, comparison(2))).toBe(true);
    expect(live.current()?.writes).toEqual(["one.txt"]);
    const files = [fileChange("one.txt", 2, 1)];
    expect(live.observe(s.turn, comparison(3, files))).toBe(true);
    expect(live.current()).toEqual({ files, writes: [], omitted: 0 });
    expect(live.observe(s.turn, comparison(2))).toBe(false);
    expect(live.observe(s.turn, comparison(3))).toBe(true);
    expect(live.current()).toEqual({ files: [], writes: [], omitted: 0 });
    log.pushEvent(turnEnded(1, "completed", 4));
    expect(live.observe(s.turn, comparison(3, files))).toBe(false);
    log.pushEvent(workspaceSnapshotted(1, { status: "no_repository" }, [], 5));
    expect(live.current()).toBeNull();
    expect(live.observe(s.turn, comparison(3, files))).toBe(false);
  });

  it("does not carry file names into a new turn, even when the previous turn lacks a snapshot", () => {
    const log = new ChatLog();
    log.pushEvent(start);
    log.pushEvent(dispatch);
    log.pushEvent(toolResult("a", s, { status: "ok", content: [] }, 3));
    expect(log.liveChanges.current()?.writes).toEqual(["one.txt"]);
    log.pushEvent(evt({ journal: { type: "turn_started", turn: step(2, 0).turn, trigger: "user_input" } }, 4));
    expect(log.liveChanges.current()).toBeNull();
  });
});

it("keeps late decisions, replay and reused call IDs on one card per step", () => {
  const log = new ChatLog();
  const key = "repeat" as ToolCallId;
  log.pushEvent(assistantMessage(step(0, 0), "", [call(key,"bash")], "", 0));
  log.pushEvent(toolCallDispatched(key, step(0, 0), 1));
  log.pushEvent(toolResult(key, step(0, 0), { status: "synthetic", reason: "denied", message: "no" }, 2));
  const late = evt({ journal: { type: "approval_decided", call: key, decision: "deny" } }, 3);
  log.pushEvent(late);
  log.pushEvent(assistantMessage(step(1, 0), "", [call(key,"bash")], "", 4));
  log.pushEvent(late);
  log.pushEvent(toolCallDispatched(key, step(1, 0), 5));
  log.pushEvent(evt({journal:{ type:"approval_decided", call:key, decision:"allow_once" }},6));
  log.pushEvent(toolResult(key, step(1, 0), { status: "ok", content: [] }, 7));
  expect(log.items()).toMatchObject([
    {kind:"tool",card:{approval:"deny",state:{kind:"skipped",reason:"denied"}}},
    {kind:"tool",card:{approval:"allow_once",state:{kind:"ok"}}},
  ]);
});
