// `trace.ts`'s own test file (observability-plan.md Task 1, "Tests first"), the same fixture
// style `chat.test.ts` already uses: hand-built `Event[]` literals in, values out, no DOM
// (`vitest.config.ts`'s `environment: "node"`, Global Constraint 13).
import { describe, expect, it } from "vitest";

import { TraceLog } from "./trace";
import { JOURNAL_KINDS } from "../wire/generated/kinds";
import type { CacheBreakReason } from "../wire/generated/CacheBreakReason";
import type { Event } from "../wire/generated/Event";
import type { EventBody } from "../wire/generated/EventBody";
import type { HookDecision } from "../wire/generated/HookDecision";
import type { HookHandlerId } from "../wire/generated/HookHandlerId";
import type { HookPoint } from "../wire/generated/HookPoint";
import type { LatencyPhase } from "../wire/generated/LatencyPhase";
import type { PermissionMode } from "../wire/generated/PermissionMode";
import type { Seq } from "../wire/generated/Seq";
import type { SessionId } from "../wire/generated/SessionId";
import type { StepId } from "../wire/generated/StepId";
import type { SyntheticReason } from "../wire/generated/SyntheticReason";
import type { ToolCallId } from "../wire/generated/ToolCallId";
import type { ToolCallRef } from "../wire/generated/ToolCallRef";
import type { TurnEndReason } from "../wire/generated/TurnEndReason";
import type { TurnTrigger } from "../wire/generated/TurnTrigger";
import type { UserOrigin } from "../wire/generated/UserOrigin";

// ---------------------------------------------------------------------------------------
// Fixture builders -- minimal, valid wire shapes, mirroring `chat.test.ts`'s own style.
// ---------------------------------------------------------------------------------------

function step(turn: number, s: number): StepId {
  return { turn: turn as never, step: s };
}

function evt(body: EventBody, seqNum: number, atMs: number): Event {
  return { seq: seqNum as never, session: "s1" as SessionId, at: atMs as never, body };
}

function turnStarted(turn: number, seqNum: number, atMs: number, trigger: TurnTrigger = "user_input"): Event {
  return evt({ journal: { type: "turn_started", turn: turn as never, trigger } }, seqNum, atMs);
}

function turnEnded(turn: number, reason: TurnEndReason, seqNum: number, atMs: number): Event {
  return evt({ journal: { type: "turn_ended", turn: turn as never, reason } }, seqNum, atMs);
}

function stepStarted(s: StepId, seqNum: number, atMs: number): Event {
  return evt({ journal: { type: "step_started", step: s } }, seqNum, atMs);
}

function stepEnded(s: StepId, seqNum: number, atMs: number): Event {
  return evt({ journal: { type: "step_ended", step: s } }, seqNum, atMs);
}

function requestStarted(s: StepId, seqNum: number, atMs: number, model = "m"): Event {
  return evt({ journal: { type: "request_started", step: s, model, prefix_digest: "d", params_digest: "d" } }, seqNum, atMs);
}

function requestFailed(s: StepId, seqNum: number, atMs: number): Event {
  return evt({ journal: { type: "request_failed", step: s, error: { class: "timeout", recovery: "retry", message: "temporary timeout", retry_after_ms: null, source: { source: "harness" } } } }, seqNum, atMs);
}

function streamDelta(s: StepId, seqNum: number, atMs: number): Event {
  return evt({ journal: { type: "stream_delta", step: s, block: 0, delta: { type: "text", text: "x" } } }, seqNum, atMs);
}

function assistantMessage(s: StepId, seqNum: number, atMs: number, text = "", calls: ToolCallRef[] = []): Event {
  const content = text.length > 0 ? [{ type: "text" as const, text }] : [];
  return evt({ surface: { type: "assistant_message", step: s, content, calls, stop_reason: "end_turn", source_deltas: [] } }, seqNum, atMs);
}

function userMessage(s: StepId, origin: UserOrigin, text: string, seqNum: number, atMs = 0): Event {
  return evt({ surface: { type: "user_message", step: s, slot: 0, origin, content: [{ type: "text", text }] } }, seqNum, atMs);
}

function toolCallDispatched(callId: string, s: StepId, name: string, args: unknown, seqNum: number, atMs: number): Event {
  return evt({ journal: { type: "tool_call_dispatched", call: callId as ToolCallId, step: s, slot: 0, name, args } }, seqNum, atMs);
}

function toolResultOk(callId: string, s: StepId, text: string, seqNum: number, atMs: number): Event {
  return evt(
    { surface: { type: "tool_result", call: callId as ToolCallId, step: s, slot: 0, outcome: { status: "ok", content: [{ type: "text", text }] } } },
    seqNum,
    atMs,
  );
}

function toolResultFailed(callId: string, s: StepId, message: string, seqNum: number, atMs: number): Event {
  return evt(
    { surface: { type: "tool_result", call: callId as ToolCallId, step: s, slot: 0, outcome: { status: "failed", class: "transient" as never, message } } },
    seqNum,
    atMs,
  );
}

function toolCallSkipped(callId: string, s: StepId, reason: SyntheticReason, seqNum: number, atMs: number): Event {
  return evt({ journal: { type: "tool_call_skipped", call: callId as ToolCallId, step: s, slot: 0, reason } }, seqNum, atMs);
}

function approvalRequested(callId: string, seqNum: number, atMs: number): Event {
  return evt({ journal: { type: "approval_requested", call: callId as ToolCallId, summary: "s", policy: "p" } }, seqNum, atMs);
}

function approvalDecided(callId: string, seqNum: number, atMs: number): Event {
  return evt({ journal: { type: "approval_decided", call: callId as ToolCallId, decision: "allow_once" } }, seqNum, atMs);
}

function metricLatency(phase: LatencyPhase, ms: number, seqNum: number, atMs: number): Event {
  return evt({ journal: { type: "metric", sample: { metric: "latency", phase, ms } } }, seqNum, atMs);
}

function metricTokens(input: number, output: number, cacheRead: number, cacheWrite: number, seqNum: number, atMs: number): Event {
  return evt(
    { journal: { type: "metric", sample: { metric: "tokens", model: "m", input, output, cache_read: cacheRead, cache_write: cacheWrite } } },
    seqNum,
    atMs,
  );
}

function metricCachePrefix(hit: boolean, breakReason: CacheBreakReason | null, seqNum: number, atMs: number): Event {
  return evt({ journal: { type: "metric", sample: { metric: "cache_prefix", hit, prefix_digest: "d", break_reason: breakReason } } }, seqNum, atMs);
}

// hooks.md §7.3 / trace.ts's `JOURNAL_ROLE` comment: both hook kinds are no-ops in this fold this
// milestone, so these two builders exist only to feed the "no-op" tests below -- no other fixture
// in this file uses them.
function hookInvoked(point: HookPoint, handler: string, turn: number | null, seqNum: number, atMs: number): Event {
  return evt(
    { journal: { type: "hook_invoked", turn: turn === null ? null : (turn as never), point, handler: handler as HookHandlerId, matcher: "*" } },
    seqNum,
    atMs,
  );
}

function hookSettled(point: HookPoint, handler: string, turn: number | null, decision: HookDecision, seqNum: number, atMs: number): Event {
  return evt(
    {
      journal: {
        type: "hook_settled",
        turn: turn === null ? null : (turn as never),
        point,
        handler: handler as HookHandlerId,
        outcome: { outcome: "exited", code: 0 },
        decision,
        exit_code: 0,
        stderr_summary: "",
        updated_input_ignored: false,
        // duration_ms generates as a TS number (hooks-plan.md Task 13's own "Extra item":
        // #[ts(type = "number")] on HookSettled.duration_ms) -- NOT folded into stepMs/
        // toolSumMs/toolUnionMs or any other figure by this fold, which is exactly what the
        // no-op tests below assert.
        duration_ms: 7,
      },
    },
    seqNum,
    atMs,
  );
}

// permission-modes-plan.md Task 5/8, trace.ts's `JOURNAL_ROLE` comment: a mode change is a no-op
// in this fold -- it gets a row in the TRANSCRIPT (chat.ts), not the trace pane.
function permissionModeChanged(from: PermissionMode, to: PermissionMode, pending: boolean, seqNum: number, atMs: number): Event {
  return evt({ journal: { type: "permission_mode_changed", from, to, pending } }, seqNum, atMs);
}

// concurrent-turns-plan.md Task 7, trace.ts's `JOURNAL_ROLE` comment: a detach is a no-op in
// this fold -- it gets a row in the TRANSCRIPT (chat.ts), not the trace pane, the identical
// split `child_spawned`/`child_settled` above already have.
function childDetached(callId: string, child: string, seqNum: number, atMs: number): Event {
  return evt({ journal: { type: "child_detached", child: child as SessionId, call: callId as ToolCallId } }, seqNum, atMs);
}

function feed(log: TraceLog, events: readonly Event[]): void {
  for (const e of events) {
    log.pushEvent(e);
  }
}

// ---------------------------------------------------------------------------------------
// Test 1 -- §3.2's fifteen rows, one test apiece, against a canned two-turn burst.
// ---------------------------------------------------------------------------------------

describe("§3.2's fifteen figures (one canned two-turn burst)", () => {
  const s1 = step(1, 1);
  const s2 = step(2, 1);

  function buildFixture(): TraceLog {
    const log = new TraceLog();
    feed(log, [
      turnStarted(1, 1, 0),
      stepStarted(s1, 2, 10),
      requestStarted(s1, 3, 20),
      streamDelta(s1, 4, 30),
      assistantMessage(s1, 5, 130, "hi"),
      metricCachePrefix(true, null, 6, 131),
      metricTokens(1000, 50, 200, 0, 7, 132),
      metricLatency("time_to_first_token", 10, 8, 133),
      metricLatency("request", 140, 9, 134),
      stepEnded(s1, 10, 135),
      turnEnded(1, "completed", 11, 140),
      metricLatency("turn_total", 145, 12, 141),
      turnStarted(2, 13, 200),
      stepStarted(s2, 14, 205),
      toolCallDispatched("c1", s2, "bash", { command: "echo hi" }, 15, 210),
      toolCallDispatched("c2", s2, "read", { path: "/f" }, 16, 215),
      approvalRequested("c1", 17, 220),
      approvalDecided("c1", 18, 230),
      toolResultOk("c1", s2, "line1\nline2", 19, 260),
      toolResultOk("c2", s2, "abc", 20, 270),
      stepEnded(s2, 21, 280),
      turnEnded(2, "completed", 22, 285),
      metricLatency("turn_total", 90, 23, 286),
    ]);
    return log;
  }

  it("1. turns", () => {
    expect(buildFixture().stats().turns).toBe(2);
  });

  it("2. steps", () => {
    expect(buildFixture().stats().steps).toBe(2);
  });

  it("3. LLM time", () => {
    expect(buildFixture().stats().llmMs).toBe(110); // 130 - 20
  });

  it("4. step time (never labelled LLM)", () => {
    expect(buildFixture().stats().stepMs).toBe(140);
  });

  it("5. tool time -- the union reading", () => {
    // c1 can run only after approval at 230. c2 runs throughout the wait.
    expect(buildFixture().stats()).toMatchObject({ toolUnionMs: 55, toolSumMs: 85, approvalMs: 10 });
  });

  it("6. TTFT avg", () => {
    const stats = buildFixture().stats();
    expect(stats.ttftMs / stats.ttftSamples).toBe(10);
  });

  it("7. tok/s", () => {
    const stats = buildFixture().stats();
    // decodeTokens / (decodeMs / 1000) = 50 / (100 / 1000) = 500.
    expect(stats.decodeTokens / (stats.decodeMs / 1000)).toBe(500);
  });

  it("8. cache hit %", () => {
    const stats = buildFixture().stats();
    expect(stats.cacheRead / stats.cacheDenominator).toBeCloseTo(200 / 1200, 10);
  });

  it("9. input tok -- reused from AppState.tokens, not duplicated here", () => {
    // §3.2's own ruling: "Already computed... The trace reuses it and adds no second
    // accumulator." `TraceStats` therefore carries no `input` field at all.
    expect(Object.keys(buildFixture().stats())).not.toContain("input");
  });

  it("10. output tok -- likewise reused, not duplicated here", () => {
    expect(Object.keys(buildFixture().stats())).not.toContain("output");
  });

  it("11. per-request model bar", () => {
    const timeline = buildFixture().spans("time");
    const model = timeline?.spans.find((sp) => sp.kind === "model");
    expect(model?.startAt).toBe(20);
    expect(model?.endAt).toBe(130);
  });

  it("12. model bar TTFT split", () => {
    const timeline = buildFixture().spans("time");
    const model = timeline?.spans.find((sp) => sp.kind === "model");
    expect(model?.firstDeltaAt).toBe(30);
    // A fraction of the MODEL interval (30-20)/(130-20), never TTFT.ms / Request.ms.
    const fraction = ((model?.firstDeltaAt ?? 0) - (model?.startAt ?? 0)) / ((model?.endAt ?? 0) - (model?.startAt ?? 0));
    expect(fraction).toBeCloseTo(10 / 110, 10);
  });

  it("13. per-call tool bar", () => {
    const timeline = buildFixture().spans("time");
    const c1 = timeline?.spans.find((sp) => sp.kind === "tool" && sp.call === ("c1" as ToolCallId));
    expect(c1?.startAt).toBe(220); // the wait begins here, after dispatch
    expect(c1?.endAt).toBe(260);
  });

  it("14. tool bar wait split", () => {
    const timeline = buildFixture().spans("time");
    const c1 = timeline?.spans.find((sp) => sp.kind === "tool" && sp.call === ("c1" as ToolCallId));
    expect(c1?.approvalRequestedAt).toBe(220);
    expect(c1?.approvalDecidedAt).toBe(230);
  });

  it("15. turn duration -- Metric{Latency{TurnTotal}}, not TurnEnded.at - TurnStarted.at", () => {
    const turns = buildFixture().turns();
    expect(turns[0]?.durationMs).toBe(145);
    expect(turns[1]?.durationMs).toBe(90);
  });
});

// ---------------------------------------------------------------------------------------
// Test 2 -- LLM time excludes a failed request; the recovery ladder yields two model spans
// and one llmMs contribution.
// ---------------------------------------------------------------------------------------

describe("LLM time excludes a failed request", () => {
  it("a request with no closing AssistantMessage contributes nothing, but its span still exists, bounded by RequestFailed.at", () => {
    const log = new TraceLog();
    const s = step(1, 1);
    feed(log, [stepStarted(s, 1, 0), requestStarted(s, 2, 0), requestFailed(s, 3, 10)]);
    expect(log.stats().llmMs).toBe(0);
    const timeline = log.spans("time");
    expect(timeline?.spans).toHaveLength(1);
    expect(timeline?.spans[0]?.failed).toBe(true);
    expect(timeline?.spans[0]?.endAt).toBe(10);
  });

  it("RequestStarted -> RequestFailed -> RequestStarted -> AssistantMessage yields two model spans and one llmMs contribution", () => {
    const log = new TraceLog();
    const s = step(1, 1);
    feed(log, [
      stepStarted(s, 1, 0),
      requestStarted(s, 2, 0),
      requestFailed(s, 3, 10),
      requestStarted(s, 4, 20),
      assistantMessage(s, 5, 50, "ok"),
    ]);
    expect(log.stats().llmMs).toBe(30); // only the second, successful request
    const timeline = log.spans("time");
    expect(timeline?.spans).toHaveLength(2);
    expect(timeline?.spans[0]?.failed).toBe(true);
    expect(timeline?.spans[1]?.failed).toBe(false);
    expect(timeline?.spans[1]?.startAt).toBe(20);
    expect(timeline?.spans[1]?.endAt).toBe(50);
  });
});

// ---------------------------------------------------------------------------------------
// Test 3 -- tool time: strictly less than the sum for two overlapping calls, equal for two
// sequential ones. The strict inequality lives HERE (the e2e can only assert union <= sum).
// ---------------------------------------------------------------------------------------

describe("tool time: union vs sum", () => {
  it("union is strictly less than the sum for two overlapping calls", () => {
    const log = new TraceLog();
    const s = step(1, 1);
    feed(log, [
      toolCallDispatched("c1", s, "bash", {}, 1, 0),
      toolCallDispatched("c2", s, "bash", {}, 2, 50),
      toolResultOk("c1", s, "x", 3, 100),
      toolResultOk("c2", s, "x", 4, 150),
    ]);
    const stats = log.stats();
    expect(stats.toolUnionMs).toBe(150); // [0,100] union [50,150] = [0,150]
    expect(stats.toolSumMs).toBe(200); // 100 + 100
    expect(stats.toolUnionMs).toBeLessThan(stats.toolSumMs);
  });

  it("union equals the sum for two sequential (non-overlapping) calls", () => {
    const log = new TraceLog();
    const s = step(1, 1);
    feed(log, [
      toolCallDispatched("c3", s, "bash", {}, 1, 0),
      toolResultOk("c3", s, "x", 2, 50),
      toolCallDispatched("c4", s, "bash", {}, 3, 60),
      toolResultOk("c4", s, "x", 4, 100),
    ]);
    const stats = log.stats();
    expect(stats.toolUnionMs).toBe(90); // 50 + 40
    expect(stats.toolSumMs).toBe(90);
    expect(stats.toolUnionMs).toBe(stats.toolSumMs);
  });
});

// ---------------------------------------------------------------------------------------
// Test 4 -- tok/s excludes a request missing Tokens, its first StreamDelta, or its
// AssistantMessage; decodeMs is computed from event stamps, not Request.ms - TTFT.ms.
// ---------------------------------------------------------------------------------------

describe("tok/s: exclusion and the decodeMs computation", () => {
  it("excludes a request with Tokens but no StreamDelta (no firstDeltaAt)", () => {
    const log = new TraceLog();
    const s = step(1, 1);
    feed(log, [stepStarted(s, 1, 0), requestStarted(s, 2, 0), assistantMessage(s, 3, 100, "ok"), metricTokens(10, 20, 0, 0, 4, 101), stepEnded(s, 5, 102)]);
    const stats = log.stats();
    expect(stats.decodeMs).toBe(0);
    expect(stats.decodeTokens).toBe(0);
  });

  it("excludes a request with a StreamDelta and AssistantMessage but no Tokens sample", () => {
    const log = new TraceLog();
    const s = step(1, 1);
    feed(log, [stepStarted(s, 1, 0), requestStarted(s, 2, 0), streamDelta(s, 3, 10), assistantMessage(s, 4, 100, "ok"), stepEnded(s, 5, 101)]);
    const stats = log.stats();
    expect(stats.decodeMs).toBe(0);
    expect(stats.decodeTokens).toBe(0);
  });

  it("decodeMs comes from the two event stamps, unaffected by a long tool call in the same step", () => {
    const withoutTool = new TraceLog();
    const s1 = step(1, 1);
    feed(withoutTool, [
      stepStarted(s1, 1, 0),
      requestStarted(s1, 2, 0),
      streamDelta(s1, 3, 10),
      assistantMessage(s1, 4, 100, "ok"),
      metricTokens(10, 20, 0, 0, 5, 101),
      stepEnded(s1, 6, 102),
    ]);

    const withTool = new TraceLog();
    const s2 = step(2, 1);
    feed(withTool, [
      stepStarted(s2, 1, 0),
      requestStarted(s2, 2, 0),
      streamDelta(s2, 3, 10),
      toolCallDispatched("c1", s2, "bash", {}, 4, 15),
      assistantMessage(s2, 5, 100, "ok"),
      toolResultOk("c1", s2, "x", 6, 500_000), // a very long-running tool call
      metricTokens(10, 20, 0, 0, 7, 500_001),
      stepEnded(s2, 8, 500_002),
    ]);

    // Both requests: decode = AssistantMessage.at(100) - firstDelta.at(10) = 90, regardless of
    // how long the tool call that happened alongside the SAME step's request took.
    expect(withoutTool.stats().decodeMs).toBe(90);
    expect(withTool.stats().decodeMs).toBe(90);
    // And NOT Request.ms - TTFT.ms -- no Latency{Request}/Latency{TimeToFirstToken} sample is
    // even present in either fixture, so a decodeMs of 90 could only have come from the event
    // stamps themselves.
  });
});

// ---------------------------------------------------------------------------------------
// Test 5 -- the cache three-state.
// ---------------------------------------------------------------------------------------

describe("the cache three-state (§3.4)", () => {
  it("a hit-bearing session", () => {
    const log = new TraceLog();
    feed(log, [metricCachePrefix(true, null, 1, 0), metricTokens(100, 10, 50, 0, 2, 1)]);
    const stats = log.stats();
    expect(stats.cacheReported).toBe(true);
    expect(stats.cacheRead).toBe(50);
    expect(stats.cacheDenominator).toBe(150);
    expect(stats.unreportedRequests).toBe(0);
  });

  it("an all-attributed-miss session", () => {
    const log = new TraceLog();
    feed(log, [metricCachePrefix(false, "first_request", 1, 0), metricTokens(100, 10, 0, 0, 2, 1)]);
    const stats = log.stats();
    expect(stats.cacheReported).toBe(true);
    expect(stats.cacheRead).toBe(0);
    expect(stats.cacheDenominator).toBe(100);
  });

  it("an all-unreported session -> cacheReported: false", () => {
    const log = new TraceLog();
    feed(log, [metricCachePrefix(false, null, 1, 0), metricTokens(100, 10, 0, 0, 2, 1)]);
    const stats = log.stats();
    expect(stats.cacheReported).toBe(false);
    expect(stats.unreportedRequests).toBe(1);
    expect(stats.cacheDenominator).toBe(0);
  });

  it("no Tokens samples at all -> cacheReported: false", () => {
    const log = new TraceLog();
    expect(log.stats().cacheReported).toBe(false);
  });

  it("a step whose Finished reported usage: None -- a CachePrefix sample with NO Tokens sample ever following it -- still counts as unreported, flushed at step_ended rather than silently overwritten by the next step's own CachePrefix", () => {
    const log = new TraceLog();
    const s1 = step(1, 1);
    const s2 = step(1, 2);
    feed(log, [
      // step 1: `usage: None` at the wire -- step.rs:578 still appends the CachePrefix sample
      // unconditionally, but step.rs:586-600's "usage: None emits NOTHING" means no Tokens
      // sample ever follows it in this bracket.
      stepStarted(s1, 1, 0),
      metricCachePrefix(false, null, 2, 1),
      stepEnded(s1, 3, 2),
      // step 2: a real hit, so this session is mixed rather than all-unreported.
      stepStarted(s2, 4, 3),
      metricCachePrefix(true, null, 5, 4),
      metricTokens(100, 10, 50, 0, 6, 5),
      stepEnded(s2, 7, 6),
    ]);
    const stats = log.stats();
    expect(stats.unreportedRequests).toBe(1); // step 1's CachePrefix, not silently dropped
    expect(stats.cacheReported).toBe(true); // step 2 still reported
    expect(stats.cacheRead).toBe(50);
    expect(stats.cacheDenominator).toBe(150); // step 1 contributes to neither numerator nor denominator
  });

  it("a mixed session -> a percent PLUS a non-zero unreportedRequests", () => {
    const log = new TraceLog();
    feed(log, [
      metricCachePrefix(true, null, 1, 0),
      metricTokens(100, 10, 50, 0, 2, 1), // hit
      metricCachePrefix(false, null, 3, 2),
      metricTokens(100, 10, 0, 0, 4, 3), // unreported
    ]);
    const stats = log.stats();
    expect(stats.cacheReported).toBe(true);
    expect(stats.cacheRead).toBe(50);
    expect(stats.cacheDenominator).toBe(150);
    expect(stats.unreportedRequests).toBe(1);
  });
});

// ---------------------------------------------------------------------------------------
// Test 6 -- attribution by sample kind, four positive tests plus one negative.
// ---------------------------------------------------------------------------------------

describe("attribution by kind (§3.3's ruling)", () => {
  it("a Latency{TurnTotal} after TurnEnded (every production turn's shape) is attributed to that turn; unattributedMetric stays 0", () => {
    const log = new TraceLog();
    feed(log, [turnStarted(1, 1, 0), turnEnded(1, "completed", 2, 10), metricLatency("turn_total", 42, 3, 11)]);
    expect(log.turns()[0]?.durationMs).toBe(42);
    expect(log.stats().unattributedMetric).toBe(0);
  });

  it("a Tokens sample before the first StepStarted of a turn (preventive compaction) lands at session level", () => {
    const log = new TraceLog();
    feed(log, [turnStarted(1, 1, 0), metricCachePrefix(false, null, 2, 1), metricTokens(100, 10, 0, 0, 3, 2)]);
    const stats = log.stats();
    expect(stats.sessionLevelTokenSamples).toBe(1);
    expect(stats.decodeMs).toBe(0); // excluded from tok/s
  });

  it("a Tokens sample with no turn open at all (manual turn/compact) does the same", () => {
    const log = new TraceLog();
    feed(log, [metricCachePrefix(false, null, 1, 0), metricTokens(100, 10, 0, 0, 2, 1)]);
    expect(log.stats().sessionLevelTokenSamples).toBe(1);
  });

  it("two Tokens samples in one step bracket (reactive compaction): tok/s uses the last one; both count toward the cache totals", () => {
    const log = new TraceLog();
    const s = step(1, 1);
    feed(log, [
      stepStarted(s, 1, 0),
      requestStarted(s, 2, 0),
      requestFailed(s, 3, 5), // ContextOverflow -> Recovery::Compress
      metricCachePrefix(false, null, 4, 6),
      metricTokens(500, 30, 0, 0, 5, 7), // the summarizer's own usage
      requestStarted(s, 6, 8),
      streamDelta(s, 7, 9),
      assistantMessage(s, 8, 100, "ok"),
      metricCachePrefix(true, null, 9, 101),
      metricTokens(10, 20, 5, 0, 10, 102), // the retried request's own usage
      stepEnded(s, 11, 103),
    ]);
    const stats = log.stats();
    // tok/s pairs with the LAST Tokens sample (output 20), not the summarizer's (output 30).
    expect(stats.decodeTokens).toBe(20);
    expect(stats.decodeMs).toBe(91); // AssistantMessage.at(100) - firstDelta.at(9)
    // Both Tokens samples were cache-classified: the summarizer's (unreported) and the retry's
    // (a hit).
    expect(stats.unreportedRequests).toBe(1);
    expect(stats.cacheRead).toBe(5);
  });

  it("negative: a Latency{Request} with no open step increments unattributedMetric and changes no figure", () => {
    const log = new TraceLog();
    feed(log, [metricLatency("request", 999, 1, 0)]);
    const stats = log.stats();
    expect(stats.unattributedMetric).toBe(1);
    expect(stats.stepMs).toBe(0);
  });
});

// ---------------------------------------------------------------------------------------
// Test 7 -- a backwards clock clamps the span to zero width and increments clockSkew; it does
// not produce a negative duration and does not drop the row.
// ---------------------------------------------------------------------------------------

describe("a non-monotonic clock (§4.8 state 5)", () => {
  it("clamps a model span to zero width, counts clockSkew, and keeps the row", () => {
    const log = new TraceLog();
    const s = step(1, 1);
    feed(log, [stepStarted(s, 1, 100), requestStarted(s, 2, 100), assistantMessage(s, 3, 50, "ok")]); // AssistantMessage.at < RequestStarted.at
    const stats = log.stats();
    expect(stats.llmMs).toBe(0);
    expect(stats.clockSkew).toBeGreaterThanOrEqual(1);
    const timeline = log.spans("time");
    expect(timeline?.spans).toHaveLength(1);
    expect(timeline?.spans[0]?.endAt).toBe(100); // clamped to startAt, never negative width
    expect(log.rows()).toHaveLength(1); // the assistant row is still present
  });

  it("clamps a tool span to zero width and counts clockSkew", () => {
    const log = new TraceLog();
    const s = step(1, 1);
    feed(log, [toolCallDispatched("c1", s, "bash", {}, 1, 100), toolResultOk("c1", s, "x", 2, 50)]);
    const stats = log.stats();
    expect(stats.toolSumMs).toBe(0);
    expect(stats.clockSkew).toBeGreaterThanOrEqual(1);
  });
});

// ---------------------------------------------------------------------------------------
// Test 8 -- an in-flight request yields a live span with durationMs: null, contributing to no
// footer figure.
// ---------------------------------------------------------------------------------------

describe("an in-flight request (§4.8 state 4)", () => {
  it("yields a live span and contributes to no footer figure", () => {
    const log = new TraceLog();
    const s = step(1, 1);
    feed(log, [stepStarted(s, 1, 0), requestStarted(s, 2, 10)]);
    const timeline = log.spans("time");
    expect(timeline?.spans).toHaveLength(1);
    expect(timeline?.spans[0]?.live).toBe(true);
    expect(timeline?.spans[0]?.endAt).toBeNull();
    expect(log.stats().llmMs).toBe(0);
  });

  it("an in-flight tool call is the same: a live bar, no figure", () => {
    const log = new TraceLog();
    const s = step(1, 1);
    feed(log, [toolCallDispatched("c1", s, "bash", {}, 1, 0)]);
    const timeline = log.spans("time");
    expect(timeline?.spans[0]?.live).toBe(true);
    expect(log.rows()[0]).toMatchObject({ kind: "tool", durationMs: null });
    expect(log.stats().toolSumMs).toBe(0);
  });
});

// ---------------------------------------------------------------------------------------
// Test 9 -- idempotence: replaying the identical Event[] through a fresh TraceLog yields a
// deep-equal TraceStats and an identical row list.
// ---------------------------------------------------------------------------------------

describe("idempotence", () => {
  it("replaying the same events through a fresh TraceLog twice yields identical stats and rows", () => {
    const s = step(1, 1);
    const events: Event[] = [
      turnStarted(1, 1, 0),
      stepStarted(s, 2, 10),
      requestStarted(s, 3, 20),
      streamDelta(s, 4, 30),
      toolCallDispatched("c1", s, "bash", { command: "echo hi" }, 5, 25),
      assistantMessage(s, 6, 130, "hi", [{ id: "c1" as ToolCallId, slot: 0, name: "bash", args: { command: "echo hi" } }]),
      toolResultOk("c1", s, "hi\n", 7, 140),
      metricCachePrefix(true, null, 8, 141),
      metricTokens(1000, 50, 200, 0, 9, 142),
      stepEnded(s, 10, 143),
      turnEnded(1, "completed", 11, 144),
      metricLatency("turn_total", 145, 12, 145),
    ];

    const a = new TraceLog();
    feed(a, events);
    const b = new TraceLog();
    feed(b, events);

    expect(a.stats()).toEqual(b.stats());
    expect(a.rows()).toEqual(b.rows());
    expect(a.turns()).toEqual(b.turns());
  });
});

// ---------------------------------------------------------------------------------------
// Test 10 -- the JournalEvent total record's census matches JOURNAL_KINDS.
// ---------------------------------------------------------------------------------------

describe("the JournalEvent total record", () => {
  it("census matches JOURNAL_KINDS -- proven by trace.ts's own module-scope census() call not throwing on import, re-asserted here as a positive fact about the generated list", () => {
    // `trace.ts`'s `census(JOURNAL_ROLE, JOURNAL_KINDS, ...)` already ran at module load (it
    // would have thrown on import if the table were not exhaustive); this test pins the
    // generated list itself is non-empty and stable, so a regression that somehow shrinks
    // `kinds.ts` to nothing would not silently make the census vacuous. Thirty-six entries as
    // of the hooks batch (thirty-four plus `hook_invoked`/`hook_settled`, kinds.ts's own
    // declaration order) -- not asserted as a literal count here, on purpose, so this test does
    // not go stale the next time `kinds.ts` grows; `new Set(...).size === .length` is the
    // property that actually matters (no duplicate name in the generated list).
    expect(JOURNAL_KINDS.length).toBeGreaterThan(0);
    expect(new Set(JOURNAL_KINDS).size).toBe(JOURNAL_KINDS.length);
  });
});

// ---------------------------------------------------------------------------------------
// Test 11 -- hook_invoked/hook_settled are no-ops in this fold this milestone (hooks.md §7.3,
// trace.ts's `JOURNAL_ROLE` comment): hooks get a row in the TRANSCRIPT, not the trace pane, and
// a hook_settled's own duration_ms is never folded into any figure here (no fabricated number,
// CLAUDE.md's Constants/honesty rule applied to a new pair of kinds).
// ---------------------------------------------------------------------------------------

describe("hook_invoked / hook_settled are no-ops (hooks.md §7.3)", () => {
  it("a full pre_tool_use invoke/settle pair around an ordinary tool call yields no extra row, no extra span, and changes no stats figure", () => {
    const s = step(1, 1);

    // seq/at stamps are IDENTICAL to the hook-bearing feed below except the two hook events are
    // simply absent -- so any divergence in rows()/spans()/stats() below is caused by the hook
    // events themselves, not by the later events shifting to different seq numbers.
    const withoutHooks = new TraceLog();
    feed(withoutHooks, [
      turnStarted(1, 1, 0),
      stepStarted(s, 2, 10),
      toolCallDispatched("c1", s, "bash", { command: "echo hi" }, 5, 20),
      toolResultOk("c1", s, "hi", 6, 30),
      stepEnded(s, 7, 40),
      turnEnded(1, "completed", 8, 45),
    ]);

    const withHooks = new TraceLog();
    feed(withHooks, [
      turnStarted(1, 1, 0),
      stepStarted(s, 2, 10),
      hookInvoked("pre_tool_use", "user:PreToolUse:0:0", 1, 3, 15),
      hookSettled("pre_tool_use", "user:PreToolUse:0:0", 1, "no_opinion", 4, 18),
      toolCallDispatched("c1", s, "bash", { command: "echo hi" }, 5, 20),
      toolResultOk("c1", s, "hi", 6, 30),
      stepEnded(s, 7, 40),
      turnEnded(1, "completed", 8, 45),
    ]);

    // Same row/span shape either way -- the two hook events contributed neither a row nor a
    // span, only the two events feed() replays through pushEvent.
    expect(withHooks.rows()).toEqual(withoutHooks.rows());
    expect(withHooks.spans("time")?.spans).toEqual(withoutHooks.spans("time")?.spans);
    // Same stats either way, in particular toolSumMs/toolUnionMs: the settled hook's own
    // duration_ms (7n above) is NOT folded into either.
    expect(withHooks.stats()).toEqual(withoutHooks.stats());
  });

  it("a session_start / session_end hook pair (turn: null) is likewise a no-op, and does not touch unattributedMetric", () => {
    const log = new TraceLog();
    feed(log, [hookInvoked("session_start", "user:SessionStart:0:0", null, 1, 0), hookSettled("session_start", "user:SessionStart:0:0", null, "no_opinion", 2, 3)]);
    expect(log.rows()).toEqual([]);
    expect(log.spans("time")).toBeNull();
    expect(log.stats().unattributedMetric).toBe(0);
  });
});

// ---------------------------------------------------------------------------------------
// permission-modes-plan.md Task 5/8 (permission-modes.md §5.3, §5.4, trace.ts's `JOURNAL_ROLE`
// comment): `permission_mode_changed` is a no-op in this fold -- it gets a row in the
// TRANSCRIPT (chat.ts), not the trace pane, the identical split `hook_settled` above has.
// ---------------------------------------------------------------------------------------

describe("permission_mode_changed is a no-op (permission-modes.md §5.3/§5.4)", () => {
  it("a mode change around an ordinary turn yields no extra row, no extra span, and changes no stats figure", () => {
    const s = step(1, 1);

    const withoutModeChange = new TraceLog();
    feed(withoutModeChange, [
      turnStarted(1, 1, 0),
      stepStarted(s, 2, 10),
      toolCallDispatched("c1", s, "bash", { command: "echo hi" }, 5, 20),
      toolResultOk("c1", s, "hi", 6, 30),
      stepEnded(s, 7, 40),
      turnEnded(1, "completed", 8, 45),
    ]);

    const withModeChange = new TraceLog();
    feed(withModeChange, [
      turnStarted(1, 1, 0),
      stepStarted(s, 2, 10),
      permissionModeChanged("ask", "plan", false, 3, 15),
      toolCallDispatched("c1", s, "bash", { command: "echo hi" }, 5, 20),
      toolResultOk("c1", s, "hi", 6, 30),
      stepEnded(s, 7, 40),
      turnEnded(1, "completed", 8, 45),
    ]);

    expect(withModeChange.rows()).toEqual(withoutModeChange.rows());
    expect(withModeChange.spans("time")?.spans).toEqual(withoutModeChange.spans("time")?.spans);
    expect(withModeChange.stats()).toEqual(withoutModeChange.stats());
  });
});

// ---------------------------------------------------------------------------------------
// concurrent-turns-plan.md Task 7 (concurrent-turns.md §8.2, §9.1 item 3, trace.ts's
// `JOURNAL_ROLE` comment): `child_detached` is a no-op in this fold -- it gets a row in the
// TRANSCRIPT (chat.ts), not the trace pane, the identical split `child_spawned`/`child_settled`
// and `permission_mode_changed` above already have.
// ---------------------------------------------------------------------------------------

describe("child_detached is a no-op (concurrent-turns.md §8.2, §9.1 item 3)", () => {
  it("a detach around an ordinary turn yields no extra row, no extra span, and changes no stats figure", () => {
    const s = step(1, 1);

    // seq/at stamps are IDENTICAL to the detach-bearing feed below except `child_detached`
    // itself is simply absent (seq 6 left as a gap) -- so any divergence in rows()/spans()/
    // stats() below is caused by that one event, not by later events shifting to different seq
    // numbers, mirroring the hook no-op test's own discipline above.
    const withoutDetach = new TraceLog();
    feed(withoutDetach, [
      turnStarted(1, 1, 0),
      stepStarted(s, 2, 10),
      toolCallDispatched("c1", s, "task", { description: "d", prompt: "p" }, 5, 20),
      toolResultOk("c1", s, "done", 7, 30),
      stepEnded(s, 8, 40),
      turnEnded(1, "completed", 9, 45),
    ]);

    const withDetach = new TraceLog();
    feed(withDetach, [
      turnStarted(1, 1, 0),
      stepStarted(s, 2, 10),
      toolCallDispatched("c1", s, "task", { description: "d", prompt: "p" }, 5, 20),
      childDetached("c1", "s-child-1", 6, 25),
      toolResultOk("c1", s, "done", 7, 30),
      stepEnded(s, 8, 40),
      turnEnded(1, "completed", 9, 45),
    ]);

    expect(withDetach.rows()).toEqual(withoutDetach.rows());
    expect(withDetach.spans("time")?.spans).toEqual(withoutDetach.spans("time")?.spans);
    expect(withDetach.stats()).toEqual(withoutDetach.stats());
  });
});

// ---------------------------------------------------------------------------------------
// Additional coverage named in Task 1's own prose (not in the numbered list, but required by
// it): row text is sanitized and truncated in THIS file, per §1.3's ruling -- the U+202E and
// truncation-boundary cases Task 4 relies on `trace.test.ts` to own.
// ---------------------------------------------------------------------------------------

describe("row text is sanitized and truncated here, not in ui/", () => {
  it("a bidi override in a user message is escaped as a visible marker", () => {
    const log = new TraceLog();
    const s = step(1, 1);
    feed(log, [userMessage(s, "human", "rm ‮exe.dcs‬ -rf", 1, 0)]);
    const row = log.rows()[0];
    expect(row?.kind).toBe("input");
    if (row?.kind === "input") {
      expect(row.text).toContain("U+202E");
      expect(row.text).not.toContain("‮");
    }
  });

  it("a message over the truncation budget is truncated with an ellipsis, matching truncateSummary's own bound", () => {
    const log = new TraceLog();
    const s = step(1, 1);
    feed(log, [userMessage(s, "human", "x".repeat(200), 1, 0)]);
    const row = log.rows()[0];
    expect(row?.kind).toBe("input");
    if (row?.kind === "input") {
      expect(row.text.length).toBeLessThan(200);
      expect(row.text.endsWith("…")).toBe(true);
    }
  });

  it("a tool result's escape characters are sanitized too", () => {
    const log = new TraceLog();
    const s = step(1, 1);
    feed(log, [toolCallDispatched("c1", s, "bash", { command: "x" }, 1, 0), toolResultOk("c1", s, "‮evil", 2, 10)]);
    const row = log.rows()[0];
    expect(row?.kind).toBe("tool");
    if (row?.kind === "tool") {
      expect(row.resultPreview).toContain("U+202E");
    }
  });
});

// ---------------------------------------------------------------------------------------
// spans(): null, never an empty timeline, when no span survives (§4.8 state 1).
// ---------------------------------------------------------------------------------------

describe("tool rows and spans reflect failed and skipped outcomes", () => {
  it("a failed tool result marks the row and span failed", () => {
    const log = new TraceLog();
    const s = step(1, 1);
    feed(log, [toolCallDispatched("c1", s, "bash", { command: "false" }, 1, 0), toolResultFailed("c1", s, "exit 1", 2, 10)]);
    expect(log.rows()[0]).toMatchObject({ kind: "tool", failed: true, durationMs: 10 });
    expect(log.spans("time")?.spans[0]?.failed).toBe(true);
  });

  it("a skipped call yields a zero-length marker carrying its SyntheticReason, with the name recovered from the declaring AssistantMessage", () => {
    const log = new TraceLog();
    const s = step(1, 1);
    feed(log, [
      assistantMessage(s, 1, 0, "", [{ id: "c1" as ToolCallId, slot: 0, name: "bash", args: {} }]),
      toolCallSkipped("c1", s, "denied", 2, 5),
    ]);
    const row = log.rows().find((r) => r.kind === "tool");
    expect(row).toMatchObject({ kind: "tool", skipped: true, skipReason: "denied", durationMs: 0 });
    if (row?.kind === "tool") {
      expect(row.name).toBe("bash");
    }
    const span = log.spans("time")?.spans.find((sp) => sp.kind === "tool");
    expect(span).toMatchObject({ skipped: true, skipReason: "denied", startAt: 5, endAt: 5 });
  });
});

describe("spans() honesty", () => {
  it("returns null, not an empty TraceTimeline, for a log with no events", () => {
    expect(new TraceLog().spans("time")).toBeNull();
  });

  it("returns a real timeline once at least one span exists", () => {
    const log = new TraceLog();
    feed(log, [userMessage(step(1, 1), "human", "hi", 1, 0)]);
    expect(log.spans("time")).not.toBeNull();
  });
});

// ---------------------------------------------------------------------------------------
// search(): null for an empty query, AND-of-substrings otherwise.
// ---------------------------------------------------------------------------------------

describe("search()", () => {
  it("returns null for an empty query", () => {
    const log = new TraceLog();
    feed(log, [userMessage(step(1, 1), "human", "hi", 1, 0)]);
    expect(log.search("")).toBeNull();
    expect(log.search("   ")).toBeNull();
  });

  it("AND-of-substrings, case-folded, whitespace-split", () => {
    const log = new TraceLog();
    const s = step(1, 1);
    feed(log, [toolCallDispatched("c1", s, "bash", { command: "echo hi" }, 1, 0)]);
    const matches = log.search("BASH echo");
    expect(matches).not.toBeNull();
    expect(matches?.has(1 as never)).toBe(true);
    expect(log.search("bash nonexistentterm")?.size).toBe(0);
  });

  // Fix pass (observability.md §4.5): "we do not [index full assistant prose]" -- a token that
  // appears ONLY inside an assistant message's own text must not match, because the index holds
  // the row's coordinates and kind word, never its prose. `nightjar` appears nowhere else in this
  // fixture (not in a tool name, not in args, not in a turn/step number).
  it("a token appearing only in assistant prose does not match (§4.5: prose is not indexed)", () => {
    const log = new TraceLog();
    const s = step(1, 1);
    feed(log, [assistantMessage(s, 1, 0, "the nightjar sings at dusk")]);
    expect(log.search("nightjar")?.size).toBe(0);
    // The row itself still carries the full text -- only the INDEX excludes it.
    const row = log.rows().find((r) => r.kind === "assistant");
    expect(row).toMatchObject({ kind: "assistant", text: "the nightjar sings at dusk" });
    // The row's own coordinates and kind word are still searchable, per §4.5's field list.
    expect(log.search("assistant")?.has(1 as never)).toBe(true);
    expect(log.search("turn 2 step 1")?.has(1 as never)).toBe(true);
  });
});

describe("measured tool execution", () => {
  it("keeps approval, worker time and slot-order delivery distinct even for a failed shell process", () => {
    const log = new TraceLog();
    const s = step(1, 1);
    const call = "slow" as ToolCallId;
    feed(log, [toolCallDispatched(call, s, "bash", {}, 1, 10), approvalRequested(call, 2, 20)]);
    expect(log.rows()[0]).toMatchObject({ waitingApproval: true, durationMs: null });
    feed(log, [
      approvalDecided(call, 3, 15020),
      evt({ journal: { type: "tool_call_finished", call, started_at: 15021, duration_ms: 83,
        process: { kind: "exited", code: 7 } } }, 4, 20000),
      toolResultOk(call, s, "everything passed", 5, 20000),
    ]);
    expect(log.stats()).toMatchObject({ approvalMs: 15000, toolUnionMs: 83, toolSumMs: 83 });
    expect(log.rows()[0]).toMatchObject({ failed: true, approvalMs: 15000, durationMs: 83, resultPreview: "Exit 7 · everything passed" });
    expect(log.spans("time")?.spans[0]).toMatchObject({ startAt: 20, endAt: 15104, executionMs: 83, failed: true });
  });

  it("counts a denied approval only as wait time", () => {
    const log = new TraceLog();
    const s = step(1, 1);
    const call = "deny" as ToolCallId;
    feed(log, [
      toolCallDispatched(call, s, "bash", {}, 1, 10),
      approvalRequested(call, 2, 20),
      evt({ journal: { type: "approval_decided", call, decision: "deny" } }, 3, 15020),
      evt({ surface: { type: "tool_result", call, step: s, slot: 0, outcome: { status: "synthetic", reason: "denied", message: "no" } } }, 4, 15030),
    ]);
    expect(log.stats()).toMatchObject({ approvalMs: 15000, toolUnionMs: 0, toolSumMs: 0 });
    expect(log.rows()[0]).toMatchObject({ skipped: true, durationMs: null, approvalMs: 15000 });
  });
});

describe("live request activity", () => {
  const s = step(1, 0);

  it("tracks the first real fragment through phase changes, then hands off to approval", () => {
    const log = new TraceLog();
    feed(log, [turnStarted(1, 0, 100), stepStarted(s, 1, 110), requestStarted(s, 2, 120, "qwen")]);
    expect(log.modelActivity()).toMatchObject({ model: "qwen", startedAt: 120, firstDeltaAt: null, phase: "waiting" });
    feed(log, [streamDelta(step(0, 0), 3, 122)]);
    expect(log.modelActivity()?.firstDeltaAt).toBeNull();
    feed(log, [evt({ journal: { type: "stream_delta", step: s, block: 0, delta: { type: "thinking", text: "plan" } } }, 4, 12120)]);
    expect(log.modelActivity()).toMatchObject({ phase: "thinking", firstDeltaAt: 12120 });
    feed(log, [streamDelta(s, 5, 12130)]);
    expect(log.modelActivity()).toMatchObject({ phase: "text", firstDeltaAt: 12120 });
    const delta = { type: "tool_args" as const, call: "c" as ToolCallId, json_fragment: "{" };
    feed(log, [evt({ journal: { type: "stream_delta", step: s, block: 2, delta } }, 6, 12140)]);
    expect(log.modelActivity()).toMatchObject({ phase: "tool_args", firstDeltaAt: 12120 });
    feed(log, [assistantMessage(s, 7, 12160), toolCallDispatched("c", s, "bash", {}, 8, 12170), approvalRequested("c", 9, 12180)]);
    expect(log.modelActivity()).toBeNull();
    expect(log.spans("time")?.spans.find((span) => span.kind === "model")).toMatchObject({ firstDeltaAt: 12120, endAt: 12160 });
  });

  it("resets on failure, retry and abort, even when an assistant message never arrives", () => {
    const log = new TraceLog();
    feed(log, [requestStarted(s, 1, 10), streamDelta(s, 2, 11), requestFailed(s, 3, 15)]);
    expect(log.modelActivity()).toBeNull();
    feed(log, [requestStarted(s, 4, 50)]);
    expect(log.modelActivity()).toMatchObject({ startedAt: 50, phase: "waiting", firstDeltaAt: null });
    feed(log, [turnEnded(1, "aborted", 5, 70)]);
    expect(log.modelActivity()).toBeNull();
    expect(log.stats().llmMs).toBe(0);
    expect(log.spans("time")?.spans.at(-1)).toMatchObject({ live: false, failed: false, stopped: true, endAt: 70 });
  });

  it("accepts loading data only for the matching silent request, including on retries", () => {
    const log = new TraceLog();
    feed(log, [requestStarted(s, 1, 10)]);
    expect(log.modelActivity()?.loaded).toBeUndefined();
    expect(log.observeResidency(step(2, 0).turn, 1 as Seq, true)).toBe(false);
    expect(log.observeResidency(s.turn, 1 as Seq, false)).toBe(true);
    expect(log.modelActivity()?.loaded).toBe(false);
    feed(log, [requestFailed(s, 2, 40), requestStarted(s, 3, 60)]);
    expect(log.observeResidency(s.turn, 1 as Seq, true)).toBe(false);
    expect(log.modelActivity()?.loaded).toBeUndefined();
    expect(log.observeResidency(s.turn, 3 as Seq, true)).toBe(true);
    expect(log.modelActivity()?.loaded).toBe(true);
    feed(log, [streamDelta(s, 4, 75)]);
    expect(log.observeResidency(s.turn, 3 as Seq, false)).toBe(false);
    expect(log.modelActivity()?.phase).toBe("text");
  });

  it("keeps retries and recovery details searchable and ends the transient status on the next attempt", () => {
    const log = new TraceLog();
    feed(log, [stepStarted(s, 0, 0), requestStarted(s, 1, 10), requestFailed(s, 2, 15),
      evt({ journal: { type: "retry_scheduled", attempt: 1, delay_ms: 2000, error: {
        class: "timeout", recovery: "retry", message: "temporary timeout", retry_after_ms: null, source: { source: "harness" },
      } } }, 3, 15)]);
    expect(log.isRetrying()).toBe(true);
    expect(log.search("timeout")?.size).toBe(2);
    expect(log.rows().at(-1)).toMatchObject({ kind: "recovery", turn: 1, detail: "Retry 1 in 2000 ms · temporary timeout" });
    feed(log, [requestStarted(s, 4, 2050), evt({ journal: { type: "recovery_applied", recovery: "rotate", detail: "changing provider" } }, 5, 2100)]);
    expect(log.isRetrying()).toBe(false);
    expect(log.search("changing provider")?.size).toBe(1);
  });

  it("keeps each routine provider notice searchable in its step", () => {
    const log = new TraceLog();
    const detail = "2 thinking block(s) dropped: dialect does not support thinking";
    feed(log, [stepStarted(s, 0, 0), requestStarted(s, 1, 10), evt({ journal: { type: "recovery_applied", recovery: "fall_back", detail } }, 2, 11)]);
    expect(log.rows()).toContainEqual({ kind: "compatibility", turn: 1, seq: 2, detail });
    expect(log.search("compatibility thinking")?.size).toBe(1);
  });
});

it("retains whole-turn elapsed and overlapping human waits on replay", () => {
  const log = new TraceLog();
  feed(log, [turnStarted(0, 1, 0), approvalRequested("a", 2, 2500), approvalRequested("b", 3, 3000),
    approvalDecided("a", 4, 3500), approvalDecided("b", 5, 5500), approvalRequested("c", 6, 6200)]);
  expect(log.turnTiming()).toEqual({started: 0, ended: null, waited: 3000, waitingSince: 6200});
  feed(log, [turnEnded(0, "aborted", 7, 7000)]);
  expect(log.turnTiming()).toEqual({started: 0, ended: 7000, waited: 3800, waitingSince: null});
  feed(log, [turnStarted(1, 8, 10000)]);
  expect(log.turnTiming()).toEqual({started: 10000, ended: null, waited: 0, waitingSince: null});
});
