import { describe, expect, it } from "vitest";

import type { Connected } from "./connection";
import {
  attemptsOf,
  bannerFor,
  echoAttribute,
  initialState,
  noComposerNoticeFor,
  turnExecutionServed,
  update,
} from "./reducer";
import type { AppEvent, AppState } from "./reducer";
import type { Event } from "../wire/generated/Event";
import type { SessionId } from "../wire/generated/SessionId";
import type { SessionSummary } from "../wire/generated/SessionSummary";

function sessionId(value: string): SessionId {
  return value as SessionId;
}

function connected(overrides: Partial<Connected> = {}): Connected {
  return {
    capabilities: { served: ["models", "sessions", "event_stream", "turn_execution"], not_yet_served: [] },
    protocolVersion: 9,
    schemaVersion: 1,
    serverVersion: "0.1.0",
    workspace: "/repo",
    ...overrides,
  };
}

function preambleEvent(seq: number): Event {
  return {
    seq: seq as never,
    session: sessionId("s1"),
    at: 0 as never,
    body: { surface: { type: "preamble", system_prompt: "sys" as never, tools: [] } },
  };
}

function readyState(): AppState {
  const summary: SessionSummary = {
    id: sessionId("s1"),
    cwd: "/repo",
    model: "m",
    created_at: 0 as never,
    updated_at: 0 as never,
    next_seq: 0 as never,
    closed: false,
    parent: null,
    forked_from: null,
    last_turn: null,
    last_step: null,
    hidden: false,
  };
  return {
    ...initialState(),
    connected: connected(),
    entry: { kind: "ready", models: [], summary },
  };
}

describe("update", () => {
  it("is pure: the same (state, event) applied twice yields deeply equal state and effect lists", () => {
    const state = initialState();
    const event: AppEvent = { type: "connection_status", status: { type: "connected" } };

    const [stateA, effectsA] = update(state, event);
    const [stateB, effectsB] = update(state, event);

    expect(stateA).toEqual(stateB);
    expect(effectsA).toEqual(effectsB);
  });

  it("applies a connection_status event and counts it", () => {
    const [state] = update(initialState(), { type: "connection_status", status: { type: "connected" } });
    expect(state.connection).toEqual({ type: "connected" });
    expect(state.appliedCount).toBe(1);
  });

  it("applies a stream_event without touching connection state, and tracks seqHigh", () => {
    const [state] = update(initialState(), { type: "stream_event", event: preambleEvent(3) });
    expect(state.connection).toEqual({ type: "connecting" });
    expect(state.appliedCount).toBe(1);
    expect(state.seqHigh).toBe(3);
    expect(state.chat.items()).toEqual([{ kind: "session_start", tools: 0 }]);
  });

  it("seqHigh only ever grows -- a lower seq arriving later does not regress it", () => {
    let state = initialState();
    [state] = update(state, { type: "stream_event", event: preambleEvent(5) });
    [state] = update(state, { type: "stream_event", event: preambleEvent(2) });
    expect(state.seqHigh).toBe(5);
  });

  it("retry_now while cannot_connect transitions to connecting and emits a reconnect effect", () => {
    const blocked = { ...initialState(), connection: { type: "cannot_connect" as const, reason: "boom" } };
    const [state, effects] = update(blocked, { type: "retry_now" });
    expect(state.connection).toEqual({ type: "connecting" });
    expect(effects).toEqual([{ type: "reconnect" }]);
  });

  it("retry_now while not blocked is a no-op: no state change beyond the applied count, no effects", () => {
    const [state, effects] = update(initialState(), { type: "retry_now" });
    expect(state.connection).toEqual({ type: "connecting" });
    expect(effects).toEqual([]);
    expect(state.appliedCount).toBe(1);
  });

  it("no event is ever dropped: applying N events in sequence counts exactly N", () => {
    let state = initialState();
    const events: AppEvent[] = Array.from({ length: 37 }, (_, i) => ({
      type: "stream_event" as const,
      event: preambleEvent(i),
    }));
    for (const event of events) {
      [state] = update(state, event);
    }
    expect(state.appliedCount).toBe(37);
  });

  it("connected: idle -> awaiting_models, emitting exactly one models/list effect", () => {
    const [state, effects] = update(initialState(), { type: "connected", connected: connected() });
    expect(state.entry).toEqual({ kind: "awaiting_models" });
    expect(effects).toEqual([{ type: "send_request", body: { method: "models/list", params: {} } }]);
  });

  it("connected does not re-run the entry sequence once it has already progressed (Task 16's own concern)", () => {
    const progressed = { ...initialState(), entry: { kind: "awaiting_models" as const } };
    const [state, effects] = update(progressed, { type: "connected", connected: connected() });
    expect(state.entry).toEqual({ kind: "awaiting_models" });
    expect(effects).toEqual([]);
  });

  it("submit_turn while ready pushes a pending echo immediately and sends turn/submit", () => {
    const [state, effects] = update(readyState(), { type: "submit_turn", text: "hello" });
    expect(state.chat.items()).toEqual([{ kind: "user", text: "hello", echo: "pending", images: [] }]);
    expect(state.turn).toBe("running");
    expect(effects).toEqual([
      {
        type: "send_request",
        body: { method: "turn/submit", params: { session: sessionId("s1"), content: [{ type: "text", text: "hello" }] } },
      },
    ]);
  });

  it("submit_turn while a turn is already running REFUSES with a notice and sends nothing", () => {
    const running = { ...readyState(), turn: "running" as const };
    const [state, effects] = update(running, { type: "submit_turn", text: "second" });
    expect(effects).toEqual([]);
    expect(state.chat.items().some((i) => i.kind === "notice")).toBe(true);
    expect(state.chat.items().some((i) => i.kind === "user")).toBe(false);
  });

  it("rpc_reply while a turn is running just idles the turn on success; a failure fails the oldest echo", () => {
    const running = { ...readyState(), turn: "running" as const };
    running.chat.pushPendingEcho("hello");

    const [okState] = update(running, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "turn_submitted", session: sessionId("s1"), turn: 0 as never, reason: "completed" as never } },
    });
    expect(okState.turn).toBe("idle");
    expect(okState.chat.items()).toEqual([{ kind: "user", text: "hello", echo: "pending", images: [] }]);

    const failing = { ...readyState(), turn: "running" as const };
    failing.chat.pushPendingEcho("hello");
    const [failState] = update(failing, {
      type: "rpc_reply",
      outcome: { ok: false, error: { code: -1, message: "no active turn", data: null } },
    });
    expect(failState.turn).toBe("idle");
    expect(failState.chat.items()).toEqual([{ kind: "user", text: "hello", echo: "failed", images: [] }]);
  });
});

describe("attemptsOf", () => {
  it("is zero outside `reconnecting`", () => {
    expect(attemptsOf({ type: "connecting" })).toBe(0);
    expect(attemptsOf({ type: "connected" })).toBe(0);
    expect(attemptsOf({ type: "offline" })).toBe(0);
    expect(attemptsOf({ type: "cannot_connect", reason: "x" })).toBe(0);
  });

  it("reports the real attempt count while reconnecting", () => {
    expect(attemptsOf({ type: "reconnecting", attempt: 3, retryInSeconds: 8 })).toBe(3);
  });
});

describe("bannerFor", () => {
  it("renders nothing for connecting and connected -- no banner for 'everything is fine'", () => {
    expect(bannerFor({ type: "connecting" })).toEqual({ sentence: null, showRetry: false });
    expect(bannerFor({ type: "connected" })).toEqual({ sentence: null, showRetry: false });
  });

  it("reconnecting names the countdown and offers Retry now", () => {
    const content = bannerFor({ type: "reconnecting", attempt: 2, retryInSeconds: 4 });
    expect(content.sentence).toContain("4s");
    expect(content.sentence).toContain("2");
    expect(content.showRetry).toBe(true);
  });

  it("offline shows no countdown, because no timer is running", () => {
    const content = bannerFor({ type: "offline" });
    expect(content.sentence).toBe("offline — waiting for the network");
    expect(content.sentence).not.toMatch(/\d/);
    expect(content.showRetry).toBe(false);
  });

  it("cannot_connect names the typed reason and offers Retry now", () => {
    const content = bannerFor({ type: "cannot_connect", reason: "version mismatch: found 3, expected 9" });
    expect(content.sentence).toBe("cannot connect: version mismatch: found 3, expected 9");
    expect(content.showRetry).toBe(true);
  });

  it("all three failure states produce distinct sentences", () => {
    const sentences = [
      bannerFor({ type: "reconnecting", attempt: 1, retryInSeconds: 5 }).sentence,
      bannerFor({ type: "offline" }).sentence,
      bannerFor({ type: "cannot_connect", reason: "boom" }).sentence,
    ];
    expect(new Set(sentences).size).toBe(3);
  });
});

describe("turnExecutionServed / noComposerNoticeFor", () => {
  it("is false with no handshake at all", () => {
    expect(turnExecutionServed(null)).toBe(false);
  });

  it("is true only when the capability is actually served", () => {
    expect(turnExecutionServed(connected({ capabilities: { served: ["turn_execution"], not_yet_served: [] } }))).toBe(
      true,
    );
    expect(turnExecutionServed(connected({ capabilities: { served: [], not_yet_served: ["turn_execution"] } }))).toBe(
      false,
    );
  });

  it("renders the honest no-composer notice only once a session is ready and TurnExecution is unserved", () => {
    const ready = readyState();
    const unserved = { ...ready, connected: connected({ capabilities: { served: [], not_yet_served: ["turn_execution"] } }) };
    expect(noComposerNoticeFor(unserved.connected, unserved.entry)).not.toBeNull();
    expect(noComposerNoticeFor(ready.connected, ready.entry)).toBeNull();
    expect(noComposerNoticeFor(unserved.connected, { kind: "awaiting_models" })).toBeNull();
  });
});

describe("echoAttribute", () => {
  it("is none before any message has been sent", () => {
    expect(echoAttribute(initialState().chat)).toBe("none");
  });

  it("reports the most recently sent message's echo state", () => {
    const state = readyState();
    state.chat.pushPendingEcho("hi");
    expect(echoAttribute(state.chat)).toBe("pending");
  });
});
