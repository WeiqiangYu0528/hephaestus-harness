import { describe, expect, it } from "vitest";

import { HIDDEN_JOURNAL_COUNT, SHOWN_JOURNAL_COUNT, ChatLog } from "./chat";
import { JOURNAL_KINDS } from "../wire/generated/kinds";
import type { Event } from "../wire/generated/Event";
import type { EventBody } from "../wire/generated/EventBody";
import type { SessionId } from "../wire/generated/SessionId";
import type { StepId } from "../wire/generated/StepId";
import type { ToolCallId } from "../wire/generated/ToolCallId";
import type { ToolCallRef } from "../wire/generated/ToolCallRef";
import type { ToolOutcome } from "../wire/generated/ToolOutcome";
import type { UserOrigin } from "../wire/generated/UserOrigin";

// ---------------------------------------------------------------------------------------
// Fixture builders -- minimal, valid wire shapes; `seq`/`at` are irrelevant to every test
// below except the census one, so they default to 0.
// ---------------------------------------------------------------------------------------

function step(turn: number, s: number): StepId {
  return { turn: turn as never, step: s };
}

function call(id: string, name: string, args: unknown = {}): ToolCallRef {
  return { id: id as ToolCallId, slot: 0, name, args };
}

function evt(body: EventBody, seqNum = 0): Event {
  return { seq: seqNum as never, session: "s1" as SessionId, at: 0 as never, body };
}

function preamble(toolCount: number, seqNum = 0): Event {
  return evt(
    { surface: { type: "preamble", system_prompt: "sys" as never, tools: Array.from({ length: toolCount }, () => ({ name: "t", description: "", input_schema: {} })) } },
    seqNum,
  );
}

function userMessage(origin: UserOrigin, text: string, seqNum = 0): Event {
  return evt({ surface: { type: "user_message", step: step(0, 0), slot: 0, origin, content: [{ type: "text", text }] } }, seqNum);
}

function assistantMessage(
  s: StepId,
  text: string,
  calls: ToolCallRef[] = [],
  thinking = "",
  seqNum = 0,
): Event {
  const content = [
    ...(thinking.length > 0 ? [{ type: "thinking" as const, text: thinking, signature: null }] : []),
    ...(text.length > 0 ? [{ type: "text" as const, text }] : []),
  ];
  return evt(
    { surface: { type: "assistant_message", step: s, content, calls, stop_reason: "end_turn", source_deltas: [] } },
    seqNum,
  );
}

function toolResult(callId: string, s: StepId, outcome: ToolOutcome, seqNum = 0): Event {
  return evt({ surface: { type: "tool_result", call: callId as ToolCallId, step: s, slot: 0, outcome } }, seqNum);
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

function requestFailed(s: StepId, message: string, seqNum = 0): Event {
  return evt(
    {
      journal: {
        type: "request_failed",
        step: s,
        error: { class: "timeout", recovery: "retry", message, retry_after_ms: null, source: { source: "harness" } },
      },
    },
    seqNum,
  );
}

function metric(seqNum = 0): Event {
  return evt({ journal: { type: "metric", sample: { metric: "cache_prefix", hit: true, prefix_digest: "d", break_reason: null } } }, seqNum);
}

describe("ChatLog.pushEvent -- a canned turn burst", () => {
  it("test 1: yields user text, assistant text, and cards in declared order", () => {
    const log = new ChatLog();
    log.pushEvent(preamble(2));
    log.pushEvent(userMessage("human", "hello"));
    log.pushEvent(assistantMessage(step(0, 0), "sure, let me check", [call("c1", "bash"), call("c2", "read")]));

    expect(log.items()).toEqual([
      { kind: "session_start", tools: 2 },
      { kind: "user", text: "hello", echo: "confirmed", images: [] },
      { kind: "assistant", thinking: "", text: "sure, let me check", images: [] },
      { kind: "tool", card: { call: "c1", name: "bash", summary: "", state: { kind: "running" } } },
      { kind: "tool", card: { call: "c2", name: "read", summary: "", state: { kind: "running" } } },
    ]);
  });
});

describe("tool-card resolution", () => {
  it("test 2: a ToolResult flips exactly that card and no other, including when two cards share a name", () => {
    const log = new ChatLog();
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "bash"), call("c2", "bash")]));
    log.pushEvent(toolResult("c1", step(0, 0), { status: "ok", content: [{ type: "text", text: "done" }] }));

    const items = log.items();
    expect(items[0]).toMatchObject({ kind: "tool", card: { call: "c1", state: { kind: "ok" } } });
    expect(items[1]).toMatchObject({ kind: "tool", card: { call: "c2", state: { kind: "running" } } });
  });

  it("test 3: a ToolResult for an undeclared call becomes a notice, not a dropped frame", () => {
    const log = new ChatLog();
    log.pushEvent(toolResult("ghost", step(0, 0), { status: "ok", content: [] }));
    expect(log.items()).toEqual([{ kind: "notice", text: "tool result for undeclared call ghost" }]);
  });

  it("test 4: failed and synthetic results render their message and reason", () => {
    const log = new ChatLog();
    log.pushEvent(assistantMessage(step(0, 0), "", [call("c1", "bash"), call("c2", "bash")]));
    log.pushEvent(toolResult("c1", step(0, 0), { status: "failed", class: "tool_failure", message: "boom" }));
    log.pushEvent(toolResult("c2", step(0, 0), { status: "synthetic", reason: "denied", message: "policy denied it" }));

    const items = log.items();
    expect(items[0]).toMatchObject({ card: { state: { kind: "failed", message: "boom" } } });
    expect(items[1]).toMatchObject({ card: { state: { kind: "skipped", reason: "denied", message: "policy denied it" } } });
  });
});

describe("streaming", () => {
  it("test 5: Delta::ToolArgs changes nothing", () => {
    const log = new ChatLog();
    log.pushEvent(requestStarted(step(0, 0)));
    log.pushEvent(streamDeltaToolArgs(step(0, 0)));
    expect(log.items()).toEqual([{ kind: "streaming", step: step(0, 0), thinking: "", text: "" }]);
  });

  it("test 6: RequestFailed removes the streaming item WHOLE and leaves a warning", () => {
    const log = new ChatLog();
    log.pushEvent(requestStarted(step(0, 0)));
    log.pushEvent(streamDeltaText(step(0, 0), "partial"));
    log.pushEvent(requestFailed(step(0, 0), "timed out"));

    expect(log.items()).toEqual([{ kind: "warning", text: "request failed: timed out" }]);
  });

  it("accumulates text and thinking deltas in place, growing the same item", () => {
    const log = new ChatLog();
    log.pushEvent(streamDeltaThinking(step(0, 0), "hm"));
    log.pushEvent(streamDeltaText(step(0, 0), "he"));
    log.pushEvent(streamDeltaText(step(0, 0), "llo"));
    expect(log.items()).toEqual([{ kind: "streaming", step: step(0, 0), thinking: "hm", text: "hello" }]);
  });

  it("test 11: replay equivalence -- deltas plus the AssistantMessage equal the AssistantMessage alone", () => {
    const withDeltas = new ChatLog();
    withDeltas.pushEvent(requestStarted(step(0, 0)));
    withDeltas.pushEvent(streamDeltaThinking(step(0, 0), "thinking"));
    withDeltas.pushEvent(streamDeltaText(step(0, 0), "final"));
    withDeltas.pushEvent(assistantMessage(step(0, 0), "final", [], "thinking"));

    const messageOnly = new ChatLog();
    messageOnly.pushEvent(assistantMessage(step(0, 0), "final", [], "thinking"));

    expect(withDeltas.items()).toEqual(messageOnly.items());
  });
});

describe("echo reconciliation", () => {
  it("test 7a: the OLDEST pending echo whose text matches is the one confirmed", () => {
    const log = new ChatLog();
    log.pushPendingEcho("same text");
    log.pushPendingEcho("same text");
    log.pushEvent(userMessage("human", "same text"));

    expect(log.items()).toEqual([
      { kind: "user", text: "same text", echo: "confirmed", images: [] },
      { kind: "user", text: "same text", echo: "pending", images: [] },
    ]);
  });

  it("test 7b: a steer's echo reconciles by TEXT, even though it is not the oldest pending one", () => {
    const log = new ChatLog();
    log.pushPendingEcho("running turn's own submit"); // older, still pending -- never touched
    log.pushPendingEcho("the steer line");
    log.pushEvent(userMessage("steer", "the steer line"));

    expect(log.items()).toEqual([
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
    expect(log.items()).toEqual([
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
    expect(log.items()).toEqual([
      { kind: "user", text: "mine", echo: "pending", images: [] },
      { kind: "user", text: "someone else's message", echo: "confirmed", images: [] },
    ]);
  });

  it("the porting hazard: removeStreaming shifts pending-echo indices so a later resolve targets the right item", () => {
    const log = new ChatLog();
    log.pushPendingEcho("echo"); // index 0
    log.pushEvent(requestStarted(step(0, 0))); // index 1 -- will be removed
    log.pushEvent(requestFailed(step(0, 0), "boom")); // removes index 1, adds a warning at 1
    log.pushEvent(userMessage("human", "echo")); // must still resolve index 0, not a stale index
    expect(log.items()).toEqual([
      { kind: "user", text: "echo", echo: "confirmed", images: [] },
      { kind: "warning", text: "request failed: boom" },
    ]);
  });
});

describe("Shadow", () => {
  it("test 9: renders as a one-line notice; the shadowed item stays exactly where it was", () => {
    const log = new ChatLog();
    log.pushEvent(userMessage("human", "keep me"));
    log.pushEvent(shadow());
    expect(log.items()).toEqual([
      { kind: "user", text: "keep me", echo: "confirmed", images: [] },
      { kind: "compacted", cause: { cause: "pruning", nodes_pruned: 3 } },
    ]);
  });
});

describe("hidden journal events", () => {
  it("a TurnEnded with reason Completed is silent; a non-Completed reason renders a turn_note", () => {
    const log = new ChatLog();
    log.pushEvent(turnEnded(0, "completed"));
    expect(log.items()).toEqual([]);
    log.pushEvent(turnEnded(0, "aborted"));
    expect(log.items()).toEqual([{ kind: "turn_note", turn: 0, reason: "aborted" }]);
  });

  it("Metric and other bookkeeping kinds are hidden entirely", () => {
    const log = new ChatLog();
    log.pushEvent(metric());
    expect(log.items()).toEqual([]);
  });
});

describe("test 8: the JournalEvent census", () => {
  it("JOURNAL_KINDS has 29 entries and this module's own table matches it exactly, 22 hidden", () => {
    expect(JOURNAL_KINDS.length).toBe(29);
    expect(HIDDEN_JOURNAL_COUNT).toBe(22);
    expect(SHOWN_JOURNAL_COUNT).toBe(7);
    expect(HIDDEN_JOURNAL_COUNT + SHOWN_JOURNAL_COUNT).toBe(JOURNAL_KINDS.length);
  });
});
