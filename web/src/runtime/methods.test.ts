// web-client-plan.md Task 18's "Tests first" list, in order: (1)/(2)/(3) the partition's three
// failure modes against synthetic fixtures (proving `checkPartition` is not vacuous before
// trusting it against the real data); (4) the layer-1 walk reaches all nine `SLOT_BOUND`
// methods. (5) -- the layer-2 log's subset property -- lives in `web/tests/e2e/coverage.spec.ts`
// instead, since it needs a real `scripted_daemon` subprocess this file cannot spawn.
import { describe, expect, it } from "vitest";

import type { Connected } from "./connection";
import { ConnectionRuntime } from "./connection";
import type { ConnectionCallbacks, Socket } from "./connection";
import { CONTROL, NEVER, SLOT_BOUND, checkPartition, partitionInvariants, reachableOnTheWire } from "./methods";
import type { AppEvent, AppState, Effect } from "./reducer";
import { initialState, update } from "./reducer";
import { REQUEST_METHODS } from "../wire/generated/kinds";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";
import type { SessionId } from "../wire/generated/SessionId";
import type { SessionSummary } from "../wire/generated/SessionSummary";

// ---------------------------------------------------------------------------------------
// Fixtures -- deliberately NOT imported from `reducer.test.ts` (nothing in this codebase
// shares test fixtures across files, `connection.test.ts`'s own `fakeSocket`/`fakeCallbacks`
// included); kept minimal and local, mirroring the shapes `reducer.test.ts` already
// establishes for the same wire types.
// ---------------------------------------------------------------------------------------

function sessionId(value: string): SessionId {
  return value as SessionId;
}

function connectedFixture(): Connected {
  return {
    capabilities: { served: ["models", "sessions", "event_stream", "turn_execution"], not_yet_served: [] },
    protocolVersion: 9,
    schemaVersion: 1,
    serverVersion: "test",
    workspace: "/repo",
  };
}

function model(): ModelProfileView {
  return { name: "default", model_tag: "gpt-4o", dialect: "openai", base_url: "http://x" };
}

function summary(overrides: Partial<SessionSummary> = {}): SessionSummary {
  return {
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
    ...overrides,
  };
}

function fakeSocket(): { socket: Socket; sent: string[] } {
  const sent: string[] = [];
  const socket: Socket = {
    send: (data) => sent.push(data),
    close: () => {},
    onopen: null,
    onmessage: null,
    onclose: null,
    onerror: null,
  };
  return { socket, sent };
}

function fakeCallbacks(): ConnectionCallbacks {
  return {
    onRouted: () => {},
    onBadFrame: () => {},
    onClose: () => {},
  };
}

// ---------------------------------------------------------------------------------------
// (1)/(2)/(3): the partition's failure modes, against `checkPartition` directly (not the real
// data) -- "prove, do not catch" (`constants.test.ts`'s own words for the identical shape of
// argument over `missingProvenance`).
// ---------------------------------------------------------------------------------------

describe("checkPartition (generic, tested against synthetic fixtures before trusting real data)", () => {
  it("a clean partition (every universe member in exactly one bucket) reports nothing", () => {
    const result = checkPartition({ a: ["x", "y"], b: ["z"] }, ["x", "y", "z"]);
    expect(result).toEqual({ overlaps: [], unbucketed: [], phantom: [] });
  });

  it("test 2: a method present in two buckets is caught as an overlap", () => {
    const result = checkPartition({ a: ["x", "y"], b: ["y", "z"] }, ["x", "y", "z"]);
    expect(result.overlaps).toEqual([{ method: "y", buckets: ["a", "b"] }]);
    expect(result.unbucketed).toEqual([]);
  });

  it("test 3: a universe method in no bucket is caught as unbucketed, NAMING it", () => {
    const result = checkPartition({ a: ["x"] }, ["x", "y", "mystery/method"]);
    expect(result.unbucketed).toEqual(["y", "mystery/method"]);
    expect(result.overlaps).toEqual([]);
  });

  it("a bucket naming something outside the universe is caught as phantom", () => {
    const result = checkPartition({ a: ["x", "not-a-real-method"] }, ["x"]);
    expect(result.phantom).toEqual(["not-a-real-method"]);
  });

  it("test 1: a deliberately mis-bucketed method (moved to the wrong bucket, dropped from its own) still leaves the partition structurally clean -- proving the layer-1 walk (test 4 below), not this data-level check, is what catches THAT failure mode", () => {
    // `SLOT_BOUND`'s own `turn/submit` moved wholesale into a differently-named bucket: still
    // exactly one bucket each, so `checkPartition` alone reports clean -- structurally
    // indistinguishable from a correct assignment. This is the exact gap the module header doc
    // names ("a partition, not a set equality"): only DRIVING the real code paths (test 4) can
    // tell "assigned to the bucket matching where it is actually emitted" from "assigned to
    // some bucket, any bucket."
    const misBucketed = checkPartition(
      { SLOT_BOUND: ["initialize", "models/list"], WRONG_HOME: ["turn/submit"] },
      ["initialize", "models/list", "turn/submit"],
    );
    expect(misBucketed).toEqual({ overlaps: [], unbucketed: [], phantom: [] });
  });
});

// ---------------------------------------------------------------------------------------
// The real production partition, and the arithmetic Task 18's own text says is "checkable by
// hand and should be, once": `Request::METHODS` holds 20 entries today; the buckets are
// 9 + 3 + 8 = 20.
// ---------------------------------------------------------------------------------------

describe("the real partition: SLOT_BOUND ∪ CONTROL ∪ NEVER = REQUEST_METHODS, pairwise disjoint", () => {
  it("has no overlaps, no unbucketed methods, and no phantom entries", () => {
    expect(partitionInvariants()).toEqual({ overlaps: [], unbucketed: [], phantom: [] });
  });

  it("the arithmetic: 9 + 3 + 8 = 20 = REQUEST_METHODS.length", () => {
    expect(SLOT_BOUND.length).toBe(9);
    expect(CONTROL.length).toBe(3);
    expect(NEVER.length).toBe(8);
    expect(SLOT_BOUND.length + CONTROL.length + NEVER.length).toBe(20);
    expect(REQUEST_METHODS.length).toBe(20);
  });

  it("REQUEST_METHODS itself has no duplicate entries (a prerequisite for the partition to mean anything)", () => {
    expect(new Set(REQUEST_METHODS).size).toBe(REQUEST_METHODS.length);
  });

  it("NEVER names session/delete, blob/put, blob/get -- gui.md §8 items 7/8, each a decision recorded here rather than a default", () => {
    expect(NEVER).toContain("session/delete");
    expect(NEVER).toContain("blob/put");
    expect(NEVER).toContain("blob/get");
  });

  it("NEVER contains no turn/compact and no log/* method beyond the four inspectors + log/append", () => {
    expect(NEVER).toContain("turn/compact");
    for (const method of NEVER.filter((m) => m.startsWith("log/"))) {
      expect(["log/append", "log/events", "log/eventsBySeq", "log/context"]).toContain(method);
    }
  });

  it("reachableOnTheWire() is exactly SLOT_BOUND ∪ CONTROL, twelve methods, disjoint from NEVER", () => {
    const wire = reachableOnTheWire();
    expect(wire.size).toBe(12);
    for (const method of [...SLOT_BOUND, ...CONTROL]) {
      expect(wire.has(method)).toBe(true);
    }
    for (const method of NEVER) {
      expect(wire.has(method)).toBe(false);
    }
  });
});

// ---------------------------------------------------------------------------------------
// Test (4): the layer-1 walk. Drives the REAL code -- `ConnectionRuntime` (initialize),
// `runtime/reducer.ts`'s `update` (everything after the handshake, entry sequence included,
// exactly the way `runtime/entry.ts`'s own `advance` is reached only THROUGH `update`'s
// `rpc_reply` case, per that module's own doc: "this reducer is the one place both concerns
// meet") -- and collects every `Effect.send_request`'s method, mirroring `end_to_end.rs:856-
// 863`'s own "match on the effect variant, not the method string" discipline: a `send_control`
// effect (none are driven here -- switch/new/close/submit never produce one) would be recorded
// separately and would NOT count toward the slot-bound measurement even if one appeared.
// ---------------------------------------------------------------------------------------

describe("the layer-1 walk reaches all nine SLOT_BOUND methods, and nothing beyond them", () => {
  it("drives a full session lifecycle and collects exactly SLOT_BOUND from send_request effects", () => {
    const sentRequestMethods: string[] = [];
    const sentControlMethods: string[] = [];

    function record(effects: readonly Effect[]): void {
      for (const effect of effects) {
        if (effect.type === "send_request") {
          sentRequestMethods.push(effect.body.method);
        } else if (effect.type === "send_control") {
          sentControlMethods.push(effect.body.method);
        }
      }
    }

    function step(state: AppState, event: AppEvent): AppState {
      const [next, effects] = update(state, event);
      record(effects);
      return next;
    }

    // `initialize` -- sent by `ConnectionRuntime` the instant the socket opens, structurally
    // outside `update`'s own loop (`runtime/connection.ts`'s own doc: "the first and only frame
    // on the wire until its answer arrives"), exactly the way the TUI's own coverage test
    // records `initialize` from `Client::handshake` directly rather than from `App::update`.
    {
      const { socket, sent } = fakeSocket();
      new ConnectionRuntime(socket, fakeCallbacks(), "test-build");
      socket.onopen?.();
      expect(sent).toHaveLength(1);
      const message = JSON.parse(sent[0] ?? "{}") as { method: string };
      sentRequestMethods.push(message.method);
    }

    // The entry sequence (`runtime/entry.ts`, driven only through `update`): connected ->
    // models/list -> session/list -> (empty roster -> session/create) -> stream/subscribe.
    // `connection_status` and `connected` are two SEPARATE events (`ConnectionStatus` vs the
    // handshake payload, `AppState`'s own two fields) -- `submit_turn`'s disconnected guard
    // reads only the former, so both must fire, exactly as a real `Supervisor` fires both on a
    // successful handshake.
    let state = step(initialState(), { type: "connection_status", status: { type: "connected" } });
    state = step(state, { type: "connected", connected: connectedFixture() });
    state = step(state, { type: "rpc_reply", outcome: { ok: true, value: { type: "models", models: [model()] } } });
    state = step(state, { type: "rpc_reply", outcome: { ok: true, value: { type: "sessions", sessions: [] } } });
    const created = summary({ id: sessionId("s1") });
    state = step(state, { type: "rpc_reply", outcome: { ok: true, value: { type: "session_created", summary: created } } });
    state = step(state, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "subscribed", session: sessionId("s1"), from_seq: 0 as never } },
    });
    expect(state.entry.kind).toBe("ready");

    // turn/submit -- an ordinary submit while the slot is free (spec §6.3's table).
    state = step(state, { type: "submit_turn", text: "hi" });
    state = step(state, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "turn_submitted", session: sessionId("s1"), turn: 0 as never, reason: "completed" as never } },
    });

    // switch_session to a DIFFERENT session -- fires stream/unsubscribe first (already
    // subscribed), then session/resume, then stream/subscribe again (spec §5 (v2)).
    state = step(state, { type: "switch_session", target: sessionId("s2") });
    state = step(state, { type: "rpc_reply", outcome: { ok: true, value: { type: "unsubscribed", session: sessionId("s1") } } });
    state = step(state, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "session_resumed", summary: summary({ id: sessionId("s2") }), repaired: [] } },
    });
    state = step(state, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "subscribed", session: sessionId("s2"), from_seq: 0 as never } },
    });
    expect(state.pendingIntent).toBeNull();

    // close_session -- session/close, then the list refresh (session/list, already reached).
    state = step(state, { type: "close_session", target: sessionId("s2") });
    state = step(state, { type: "rpc_reply", outcome: { ok: true, value: { type: "session_closed", session: sessionId("s2") } } });
    step(state, { type: "rpc_reply", outcome: { ok: true, value: { type: "sessions", sessions: [] } } });

    const reached = new Set(sentRequestMethods);
    expect(reached).toEqual(new Set(SLOT_BOUND));
    // Nothing beyond the nine went out as an ORDINARY request, and no CONTROL method was
    // produced by any of the above (none of switch/new/close/submit ever should be).
    for (const method of sentRequestMethods) {
      expect(SLOT_BOUND).toContain(method);
    }
    expect(sentControlMethods).toEqual([]);
  });
});
