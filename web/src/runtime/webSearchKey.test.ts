// The Settings sheet's "Web search" key row, from the store's side (docs/design/websearch.md, user
// rulings 2026-10-03): one `websearch/key` request per intent on the ordinary slot, the daemon's
// ANSWER (never the key) kept in `AppState.webSearchKey`, and a typed key that exists in exactly
// one place -- the request it was typed for. Driven through the real reducer (`update`) with
// canned replies, no socket and no DOM (Global Constraint 13).
import { describe, expect, it } from "vitest";

import type { Connected } from "./connection";
import type { AppEvent, AppState, Effect } from "./reducer";
import { initialState, isOrdinarySlotBusy, update, webSearchKeyBusy } from "./reducer";
import type { Outcome } from "./slot";
import {
  INITIAL_WEB_SEARCH_KEY,
  WEB_SEARCH_KEY_BUSY,
  WEB_SEARCH_KEY_NOT_CONNECTED,
  redactKeyLike,
  webSearchKeyAfterReply,
  webSearchKeyFailureText,
} from "./webSearchKey";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";
import type { RpcError } from "../wire/generated/RpcError";
import type { SessionId } from "../wire/generated/SessionId";
import type { SessionSummary } from "../wire/generated/SessionSummary";
import type { WebsearchKeySource } from "../wire/generated/WebsearchKeySource";

// ---------------------------------------------------------------------------------------
// Fixtures, local to this file (nothing in this codebase shares test fixtures across files).
// ---------------------------------------------------------------------------------------

function connectedFixture(): Connected {
  return {
    capabilities: { served: ["models", "sessions", "event_stream", "turn_execution"], not_yet_served: [] },
    protocolVersion: 24,
    schemaVersion: 1,
    serverVersion: "test",
    workspace: "/repo",
    buildId: "test-build-id",
  };
}

function model(): ModelProfileView {
  return { name: "default", model_tag: "gpt-4o", dialect: "openai", base_url: "http://x", efforts: [], default_effort: null };
}

function summary(): SessionSummary {
  return {
    id: "s1" as SessionId,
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
    context_window: null,
    title: null,
    mode: "ask",
  };
}

function ok(value: Extract<Outcome, { ok: true }>["value"]): Outcome {
  return { ok: true, value };
}

function keyStatus(configured: boolean, source: WebsearchKeySource | null): Outcome {
  return ok({ type: "websearch_key", provider: "tavily", configured, source });
}

function refusal(message: string): Outcome {
  const error: RpcError = { code: -32602, message, data: null };
  return { ok: false, error };
}

/** `update`, with the effects it returned kept for the test to read. */
function stepper(initial: AppState): { state: () => AppState; send: (event: AppEvent) => Effect[] } {
  let current = initial;
  return {
    state: () => current,
    send: (event) => {
      const [next, effects] = update(current, event);
      current = next;
      return effects;
    },
  };
}

/** A client past the whole entry sequence: connected, a roster, a session, subscribed. */
function readyState(): AppState {
  const run = stepper(initialState());
  run.send({ type: "connection_status", status: { type: "connected" } });
  run.send({ type: "connected", connected: connectedFixture() });
  run.send({ type: "rpc_reply", outcome: ok({ type: "models", models: [model()] }) });
  run.send({ type: "rpc_reply", outcome: ok({ type: "sessions", sessions: [] }) });
  run.send({ type: "rpc_reply", outcome: ok({ type: "session_created", summary: summary() }) });
  run.send({ type: "rpc_reply", outcome: ok({ type: "subscribed", session: "s1" as SessionId, from_seq: 0 as never }) });
  expect(run.state().entry.kind).toBe("ready");
  expect(run.state().pendingIntent).toBeNull();
  return run.state();
}

/** Whether `needle` appears in any string reachable from `value`: own enumerable properties (so a
 * class instance's fields, `ChatLog` and `TraceLog` included -- TypeScript `private` is not a
 * runtime barrier), array elements, and the keys and values of every `Map` and `Set`. The thing a
 * leaked key would be found by. */
function reaches(value: unknown, needle: string, seen: Set<unknown> = new Set()): boolean {
  if (typeof value === "string") {
    return value.includes(needle);
  }
  if (typeof value !== "object" || value === null || seen.has(value)) {
    return false;
  }
  seen.add(value);
  if (value instanceof Map) {
    return [...value].some(([key, entry]) => reaches(key, needle, seen) || reaches(entry, needle, seen));
  }
  if (value instanceof Set) {
    return [...value].some((entry) => reaches(entry, needle, seen));
  }
  return Object.values(value).some((entry) => reaches(entry, needle, seen));
}

/** A request body as the wire would carry it. */
function wire(effects: readonly Effect[]): string[] {
  return effects.map((effect) => JSON.stringify(effect));
}

const SECRET = "tvly-dev-SECRET0123456789abcdef";

// ---------------------------------------------------------------------------------------
// The scan itself is only worth trusting if it can find something.
// ---------------------------------------------------------------------------------------

describe("reaches (the leak detector the tests below rely on)", () => {
  it("finds a string inside objects, arrays, Maps, Sets and class instances, and nothing in their absence", () => {
    class Holder {
      private readonly hidden = ["x", { deep: SECRET }];
    }
    expect(reaches({ a: [{ b: SECRET }] }, SECRET)).toBe(true);
    expect(reaches(new Map([["k", new Set([SECRET])]]), SECRET)).toBe(true);
    expect(reaches(new Holder(), SECRET)).toBe(true);
    expect(reaches({ a: [{ b: "nothing" }], c: new Map(), d: 7, e: null }, SECRET)).toBe(false);
  });

  it("is not defeated by a cycle", () => {
    const loop: Record<string, unknown> = { name: "loop" };
    loop.self = loop;
    expect(reaches(loop, SECRET)).toBe(false);
  });
});

// ---------------------------------------------------------------------------------------
// The three requests, on the ordinary slot.
// ---------------------------------------------------------------------------------------

describe("websearch_key -- the Settings sheet's three requests", () => {
  it("starts with nothing known and nothing to say", () => {
    expect(initialState().webSearchKey).toEqual({ status: null, notice: null });
    expect(INITIAL_WEB_SEARCH_KEY).toEqual({ status: null, notice: null });
  });

  it("status: one websearch/key request, action status, on the ordinary slot", () => {
    const run = stepper(readyState());
    const effects = run.send({ type: "websearch_key", action: { action: "status" } });
    expect(effects).toEqual([{ type: "send_request", body: { method: "websearch/key", params: { action: "status" } } }]);
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_websearch_key" });
    expect(isOrdinarySlotBusy(run.state())).toBe(true);
  });

  it("set: the key goes out exactly as given, in one websearch/key request", () => {
    const run = stepper(readyState());
    const effects = run.send({ type: "websearch_key", action: { action: "set", key: SECRET } });
    expect(effects).toEqual([{ type: "send_request", body: { method: "websearch/key", params: { action: "set", key: SECRET } } }]);
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_websearch_key" });
  });

  it("clear: one websearch/key request, action clear", () => {
    const run = stepper(readyState());
    const effects = run.send({ type: "websearch_key", action: { action: "clear" } });
    expect(effects).toEqual([{ type: "send_request", body: { method: "websearch/key", params: { action: "clear" } } }]);
  });

  it("works with no model provider configured: the key row has nothing to do with the model roster", () => {
    const run = stepper(initialState());
    run.send({ type: "connection_status", status: { type: "connected" } });
    run.send({ type: "connected", connected: connectedFixture() });
    run.send({ type: "rpc_reply", outcome: ok({ type: "models", models: [] }) });
    expect(run.state().entry.kind).toBe("no_provider");
    const effects = run.send({ type: "websearch_key", action: { action: "status" } });
    expect(effects).toHaveLength(1);
  });

  it("the three statuses the daemon can report are kept as {configured, source}, and free the slot", () => {
    for (const [outcome, expected] of [
      [keyStatus(false, null), { configured: false, source: null }],
      [keyStatus(true, "file"), { configured: true, source: "file" }],
      [keyStatus(true, "env"), { configured: true, source: "env" }],
    ] as const) {
      const run = stepper(readyState());
      run.send({ type: "websearch_key", action: { action: "status" } });
      const effects = run.send({ type: "rpc_reply", outcome });
      expect(effects).toEqual([]);
      expect(run.state().webSearchKey).toEqual({ status: expected, notice: null });
      expect(run.state().pendingIntent).toBeNull();
      expect(isOrdinarySlotBusy(run.state())).toBe(false);
    }
  });

  it("a later answer replaces the earlier one, and a new request clears the old notice at once", () => {
    const run = stepper(readyState());
    run.send({ type: "websearch_key", action: { action: "set", key: SECRET } });
    run.send({ type: "rpc_reply", outcome: refusal("could not write the credentials file") });
    expect(run.state().webSearchKey.notice).toBe("could not write the credentials file");
    run.send({ type: "websearch_key", action: { action: "status" } });
    expect(run.state().webSearchKey.notice).toBeNull();
    run.send({ type: "rpc_reply", outcome: keyStatus(true, "file") });
    run.send({ type: "websearch_key", action: { action: "clear" } });
    run.send({ type: "rpc_reply", outcome: keyStatus(false, null) });
    expect(run.state().webSearchKey).toEqual({ status: { configured: false, source: null }, notice: null });
  });
});

// ---------------------------------------------------------------------------------------
// Failures: the sheet's own sentence, never the transcript.
// ---------------------------------------------------------------------------------------

describe("websearch_key -- a request that fails", () => {
  it("shows the daemon's own text in the notice, keeps the status it had, frees the slot, and puts nothing in the transcript", () => {
    const run = stepper(readyState());
    run.send({ type: "websearch_key", action: { action: "status" } });
    run.send({ type: "rpc_reply", outcome: keyStatus(true, "file") });
    const chatBefore = run.state().chat.length();

    run.send({ type: "websearch_key", action: { action: "set", key: SECRET } });
    run.send({ type: "rpc_reply", outcome: refusal("the credentials file is readable by other users") });

    expect(run.state().webSearchKey).toEqual({
      status: { configured: true, source: "file" },
      notice: "the credentials file is readable by other users",
    });
    expect(run.state().pendingIntent).toBeNull();
    expect(run.state().chat.length()).toBe(chatBefore);
  });

  it("an error with no text still says something", () => {
    const state = webSearchKeyAfterReply(INITIAL_WEB_SEARCH_KEY, refusal("   "));
    expect(state.notice).toBe("The daemon refused the request.");
    expect(state.status).toBeNull();
  });

  it("an answer that is not a key status frees the slot with a notice, and changes no status", () => {
    const run = stepper(readyState());
    run.send({ type: "websearch_key", action: { action: "status" } });
    run.send({ type: "rpc_reply", outcome: keyStatus(true, "env") });
    run.send({ type: "websearch_key", action: { action: "status" } });
    run.send({ type: "rpc_reply", outcome: ok({ type: "unsubscribed", session: "s1" as SessionId }) });
    expect(run.state().pendingIntent).toBeNull();
    expect(run.state().webSearchKey.status).toEqual({ configured: true, source: "env" });
    expect(run.state().webSearchKey.notice).toBe("The daemon answered with something other than a key status.");
  });

  it("any key-shaped token in the daemon's text is redacted before it is kept", () => {
    expect(redactKeyLike("rejected tvly-dev-AbC123_x-y by the provider")).toBe("rejected [redacted] by the provider");
    expect(redactKeyLike("two: tvly-a1 and tvly-b2.")).toBe("two: [redacted] and [redacted].");
    expect(redactKeyLike("nothing secret here")).toBe("nothing secret here");
    const run = stepper(readyState());
    run.send({ type: "websearch_key", action: { action: "set", key: SECRET } });
    // A daemon that (against its own rules) echoed the key it was given.
    run.send({ type: "rpc_reply", outcome: refusal(`could not store ${SECRET}: disk full`) });
    expect(run.state().webSearchKey.notice).toBe("could not store [redacted]: disk full");
    expect(reaches(run.state(), SECRET)).toBe(false);
    expect(webSearchKeyFailureText({ code: 1, message: `bad ${SECRET}`, data: null })).toBe("bad [redacted]");
  });
});

// ---------------------------------------------------------------------------------------
// Refusals: the same one-request-at-a-time rule every ordinary request lives under.
// ---------------------------------------------------------------------------------------

describe("websearch_key -- a request that cannot be sent", () => {
  it("is refused, never queued, while another request holds the slot, and the other request is undisturbed", () => {
    const run = stepper(readyState());
    run.send({ type: "compact" });
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_compact" });

    const effects = run.send({ type: "websearch_key", action: { action: "set", key: SECRET } });

    expect(effects).toEqual([]);
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_compact" });
    expect(run.state().webSearchKey.notice).toBe(WEB_SEARCH_KEY_BUSY);
    expect(reaches(run.state(), SECRET)).toBe(false);
  });

  it("is refused while a turn/submit holds the slot", () => {
    const run = stepper(readyState());
    run.send({ type: "submit_turn", text: "hello" });
    expect(run.state().turn).toBe("running");
    const effects = run.send({ type: "websearch_key", action: { action: "status" } });
    expect(effects).toEqual([]);
    expect(run.state().webSearchKey.notice).toBe(WEB_SEARCH_KEY_BUSY);
  });

  it("is refused with a sentence of its own when there is no connection, and nothing is sent", () => {
    const run = stepper(readyState());
    run.send({ type: "connection_status", status: { type: "offline" } });
    const effects = run.send({ type: "websearch_key", action: { action: "set", key: SECRET } });
    expect(effects).toEqual([]);
    expect(run.state().webSearchKey.notice).toBe(WEB_SEARCH_KEY_NOT_CONNECTED);
    expect(run.state().pendingIntent).toBeNull();
    expect(reaches(run.state(), SECRET)).toBe(false);
  });

  it("is refused before the handshake too", () => {
    const run = stepper(initialState());
    expect(run.send({ type: "websearch_key", action: { action: "status" } })).toEqual([]);
    expect(run.state().webSearchKey.notice).toBe(WEB_SEARCH_KEY_NOT_CONNECTED);
  });

  it("webSearchKeyBusy is exactly the reducer's own refusal: the Save button is disabled when, and only when, a request would be refused", () => {
    const free = readyState();
    expect(webSearchKeyBusy(free)).toBe(false);

    const holding = stepper(readyState());
    holding.send({ type: "websearch_key", action: { action: "status" } });
    expect(webSearchKeyBusy(holding.state())).toBe(true);

    const submitting = stepper(readyState());
    submitting.send({ type: "submit_turn", text: "hello" });
    expect(webSearchKeyBusy(submitting.state())).toBe(true);

    const offline = stepper(readyState());
    offline.send({ type: "connection_status", status: { type: "offline" } });
    expect(webSearchKeyBusy(offline.state())).toBe(true);

    const starting = stepper(initialState());
    starting.send({ type: "connection_status", status: { type: "connected" } });
    starting.send({ type: "connected", connected: connectedFixture() });
    expect(starting.state().entry.kind).toBe("awaiting_models");
    expect(webSearchKeyBusy(starting.state())).toBe(true);

    for (const state of [free, holding.state(), submitting.state(), offline.state(), starting.state()]) {
      const [, effects] = update(state, { type: "websearch_key", action: { action: "status" } });
      expect(effects.length === 0, `busy=${String(webSearchKeyBusy(state))}`).toBe(webSearchKeyBusy(state));
    }
  });
});

// ---------------------------------------------------------------------------------------
// THE KEY NEVER PERSISTS (the spec's key rules, and the brief's own test).
// ---------------------------------------------------------------------------------------

describe("the typed key lives only in the request it was typed for", () => {
  it("set: the key is in the one outbound request and nowhere in the state, before or after any reply", () => {
    const run = stepper(readyState());
    const effects = run.send({ type: "websearch_key", action: { action: "set", key: SECRET } });

    // In exactly one place: the single request on its way out.
    const lines = wire(effects);
    expect(lines).toHaveLength(1);
    expect(lines[0]?.split(SECRET)).toHaveLength(2); // present once
    // Nowhere in the store while the request is in flight...
    expect(reaches(run.state(), SECRET)).toBe(false);
    expect(reaches(run.state().pendingIntent, "tvly")).toBe(false);

    // ...nor after a success...
    run.send({ type: "rpc_reply", outcome: keyStatus(true, "file") });
    expect(reaches(run.state(), SECRET)).toBe(false);
  });

  it("set that fails: the key is in no notice, no chat item and no pending intent afterwards", () => {
    const run = stepper(readyState());
    run.send({ type: "websearch_key", action: { action: "set", key: SECRET } });
    run.send({ type: "rpc_reply", outcome: refusal("the key was refused") });
    expect(reaches(run.state(), SECRET)).toBe(false);
    expect(reaches(run.state(), "SECRET0123")).toBe(false);
  });

  it("set that is refused locally: the key is not parked anywhere to be retried", () => {
    const run = stepper(readyState());
    run.send({ type: "compact" });
    run.send({ type: "websearch_key", action: { action: "set", key: SECRET } });
    // The compaction replies; nothing is left over to resend.
    const effects = run.send({ type: "rpc_reply", outcome: ok({ type: "compacted", session: "s1" as SessionId, outcome: { outcome: "nothing_to_do" } }) });
    expect(wire(effects).join("")).not.toContain(SECRET);
    expect(reaches(run.state(), SECRET)).toBe(false);
  });

  it("the events that carry no key (status, clear) are not what the scan finds either: the whole flow leaves no trace of the key", () => {
    const run = stepper(readyState());
    run.send({ type: "websearch_key", action: { action: "status" } });
    run.send({ type: "rpc_reply", outcome: keyStatus(false, null) });
    run.send({ type: "websearch_key", action: { action: "set", key: SECRET } });
    run.send({ type: "rpc_reply", outcome: keyStatus(true, "file") });
    run.send({ type: "websearch_key", action: { action: "clear" } });
    run.send({ type: "rpc_reply", outcome: keyStatus(false, null) });
    expect(reaches(run.state(), SECRET)).toBe(false);
    expect(run.state().webSearchKey).toEqual({ status: { configured: false, source: null }, notice: null });
  });
});
