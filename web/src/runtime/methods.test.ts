// web-client-plan.md Task 18's "Tests first" list, in order: (1)/(2)/(3) the partition's three
// failure modes against synthetic fixtures (proving `checkPartition` is not vacuous before
// trusting it against the real data); (4) the layer-1 walk reaches every `SLOT_BOUND` method
// this client can actually drive -- thirteen minus `blob/get`, `turn/diff`, and `turn/compact`
// (the first since batch G2, gui.md §8 item 7; the second since diffs-plan.md Task 11; the third
// since compaction-plan.md Task 12 -- see `SLOT_BOUND`'s own doc for why each is bucketed here
// but reachable by no client code path this particular walk drives: `blob/get` never at all,
// Ruling B3a; `turn/diff` only from the "View diff" control; `turn/compact` only from the
// `/compact` command, `runtime/reducer.ts`'s own `compact` case, not exercised by this
// session-lifecycle walk either). (5) -- the layer-2 log's subset property -- lives in
// `web/tests/e2e/coverage.spec.ts` instead, since it needs a real `scripted_daemon` subprocess
// this file cannot spawn.
import { describe, expect, it } from "vitest";

import type { Connected } from "./connection";
import { ConnectionRuntime } from "./connection";
import type { ConnectionCallbacks, Socket } from "./connection";
import { CONTROL, NEVER, SLOT_BOUND, checkPartition, partitionInvariants, reachableOnTheWire } from "./methods";
import type { AppEvent, AppState, Effect } from "./reducer";
import { initialState, update } from "./reducer";
import { isControlMethod } from "./slot";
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
    // "blobs" added in batch G2 (gui.md §8 item 7) -- this walk's own paste-to-attach step below
    // needs `blobsServed` to pass so `blob/put` actually reaches the wire.
    capabilities: { served: ["models", "sessions", "event_stream", "turn_execution", "blobs"], not_yet_served: [] },
    protocolVersion: 9,
    schemaVersion: 1,
    serverVersion: "test",
    workspace: "/repo",
    buildId: "test-build-id",
  };
}

function model(): ModelProfileView {
  return { name: "default", model_tag: "gpt-4o", dialect: "openai", base_url: "http://x", efforts: [], default_effort: null };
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
    context_window: null,
    // ui-mac-native-plan.md T1: `SessionSummary.title`, `null` the same "not measured by this
    // fixture" default -- a fresh session has no human prompt to derive one from yet.
    title: null,
    // permission-modes-plan.md Task 5/8 (permission-modes.md §5.2, Ruling P7): `null` is the
    // honest default here too, the same "not measured by this fixture" shape `context_window`'s
    // own default already uses.
    mode: null,
    ...overrides,
  };
}

/** permission-modes-plan.md Task 9's own driving fixture: `summary()` above defaults `mode` to
 * `null` (Ruling P7's "not loaded" shape, the honest default for a bare `session/list` row), but
 * the layer-1 walk's own `set_mode` step (below) needs a REAL mode to toggle against -- the same
 * `Some` a real `session_created`/`session_resumed` reply always carries. A separate helper
 * rather than widening `summary()`'s own default: every OTHER caller of `summary()` in this file
 * relies on the `null` default staying `null`. */
function summaryWithMode(overrides: Partial<SessionSummary> = {}): SessionSummary {
  return {
    ...summary(overrides),
    mode: "ask",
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
// hand and should be, once": `Request::METHODS` holds 21 entries today (unchanged since
// diffs-plan.md Task 8 added `turn/diff` -- compaction-plan.md Task 12 RE-buckets `turn/compact`
// from `NEVER` to `SLOT_BOUND` without adding a method); the buckets are 13 + 3 + 5 = 21.
// ---------------------------------------------------------------------------------------

describe("the real partition: SLOT_BOUND ∪ CONTROL ∪ NEVER = REQUEST_METHODS, pairwise disjoint", () => {
  it("has no overlaps, no unbucketed methods, and no phantom entries", () => {
    expect(partitionInvariants()).toEqual({ overlaps: [], unbucketed: [], phantom: [] });
  });

  it("the arithmetic: 22 + 4 + 3 = 29 = REQUEST_METHODS.length (the MCP-in-Settings spec's mcp/servers entered NEVER as a brand-new method and the Settings sheet's MCP servers group RE-BUCKETED it to SLOT_BOUND in the same commit as its sender; the ask_user spec's question/respond then arrived with its sender, the question card, and went straight into CONTROL; the T2a brief's approval/remembered entered NEVER, pending its own web task, and the T2b brief's Remembered approvals section RE-BUCKETED it to SLOT_BOUND in the same commit as its sender: 19 + 4 + 4 = 27 becomes 20 + 4 + 3 = 27; the T1b brief's session/fork and workspace/undoRestore then arrived with their senders, the message actions and the restore banner, and went straight into SLOT_BOUND: 20 + 4 + 3 = 27 becomes 22 + 4 + 3 = 29)", () => {
    expect(SLOT_BOUND.length).toBe(22);
    expect(CONTROL.length).toBe(4);
    expect(NEVER.length).toBe(3);
    expect(SLOT_BOUND.length + CONTROL.length + NEVER.length).toBe(29);
    expect(REQUEST_METHODS.length).toBe(29);
  });

  it("SLOT_BOUND names session/fork and workspace/undoRestore, and CONTROL/NEVER do not -- the T1c brief's bucketing, in the same commit as their senders (ordinary requests: the daemon answers each before it returns, nothing on the server blocks waiting for a client, so CONTROL is the wrong bucket), recorded here rather than a default", () => {
    for (const method of ["session/fork", "workspace/undoRestore"]) {
      expect(SLOT_BOUND).toContain(method);
      expect(CONTROL).not.toContain(method);
      expect(NEVER).not.toContain(method);
      expect(isControlMethod(method)).toBe(false);
    }
  });

  it("CONTROL names question/respond, and SLOT_BOUND/NEVER do not -- the ask_user spec's decision: the turn is parked inside the ask_user call waiting for this very request, so one queued behind the turn/submit that holds the ordinary slot would never be sent (the approval/respond deadlock, restated)", () => {
    expect(CONTROL).toContain("question/respond");
    expect(CONTROL).toContain("approval/respond");
    expect(SLOT_BOUND).not.toContain("question/respond");
    expect(NEVER).not.toContain("question/respond");
  });

  it("REQUEST_METHODS itself has no duplicate entries (a prerequisite for the partition to mean anything)", () => {
    expect(new Set(REQUEST_METHODS).size).toBe(REQUEST_METHODS.length);
  });

  it("SLOT_BOUND names session/delete, and NEVER does not -- gui.md §8 item 8's UI half re-bucketing (the sidebar's own delete affordance: an ordinary request, not a CONTROL method -- nothing on the server blocks waiting for a client to ask for a session to be hidden), recorded here rather than a default", () => {
    expect(SLOT_BOUND).toContain("session/delete");
    expect(CONTROL).not.toContain("session/delete");
    expect(NEVER).not.toContain("session/delete");
  });

  it("SLOT_BOUND names blob/put and blob/get -- gui.md §8 item 7's re-bucketing (batch G2), each a decision recorded here rather than a default", () => {
    expect(SLOT_BOUND).toContain("blob/put");
    expect(SLOT_BOUND).toContain("blob/get");
  });

  it("SLOT_BOUND names turn/diff -- diffs-plan.md Task 11's decision (diffs.md §6.3: an ordinary request, not a CONTROL method), recorded here rather than a default", () => {
    expect(SLOT_BOUND).toContain("turn/diff");
    expect(CONTROL).not.toContain("turn/diff");
  });

  it("SLOT_BOUND names turn/compact, and NEVER does not -- compaction-plan.md Task 12's re-bucketing (compaction.md §6.4: nothing on the server blocks waiting for a client to ask for a compaction, so there is no deadlock for a bypass to solve), recorded here rather than a default", () => {
    expect(SLOT_BOUND).toContain("turn/compact");
    expect(CONTROL).not.toContain("turn/compact");
    expect(NEVER).not.toContain("turn/compact");
  });

  it("SLOT_BOUND names skill/list, and NEVER does not -- skills-plan.md Task 11's decision (skills.md §10.2: an ordinary read, not a CONTROL method), recorded here rather than a default", () => {
    expect(SLOT_BOUND).toContain("skill/list");
    expect(CONTROL).not.toContain("skill/list");
    expect(NEVER).not.toContain("skill/list");
  });

  it("NEVER contains no log/* method beyond log/append, log/eventsBySeq, and log/context", () => {
    for (const method of NEVER.filter((m) => m.startsWith("log/"))) {
      expect(["log/append", "log/eventsBySeq", "log/context"]).toContain(method);
    }
  });

  it("SLOT_BOUND names log/events, and NEVER does not -- observability-plan.md Task 5's re-bucketing (observability.md §4.7: log/events is not one of the §6.4 inspectors the NEVER doc's own reason names, and its capability, Capability::EventStream, is already served by stream/subscribe), recorded here rather than a default", () => {
    expect(SLOT_BOUND).toContain("log/events");
    expect(CONTROL).not.toContain("log/events");
    expect(NEVER).not.toContain("log/events");
  });

  it("NEVER still names log/eventsBySeq and log/context, unchanged -- the re-bucketing moves ONE method, not the ruling", () => {
    expect(NEVER).toContain("log/eventsBySeq");
    expect(NEVER).toContain("log/context");
  });

  it("SLOT_BOUND names session/setMode, and CONTROL/NEVER do not -- permission-modes-plan.md Task 5/8's decision (permission-modes.md §6.1, §6.2: dispatch_set_mode appends and answers synchronously, so nothing on the server blocks waiting for a client's answer and CONTROL is the wrong bucket), recorded here rather than a default", () => {
    expect(SLOT_BOUND).toContain("session/setMode");
    expect(CONTROL).not.toContain("session/setMode");
    expect(NEVER).not.toContain("session/setMode");
  });

  it("SLOT_BOUND names websearch/key, and CONTROL/NEVER do not -- the websearch spec's key method, re-bucketed from NEVER by the Settings sheet's key field (an ordinary request: the daemon answers status/set/clear synchronously and nothing on the server blocks waiting for a client, so CONTROL is the wrong bucket), recorded here rather than a default", () => {
    expect(SLOT_BOUND).toContain("websearch/key");
    expect(CONTROL).not.toContain("websearch/key");
    expect(NEVER).not.toContain("websearch/key");
  });

  it("SLOT_BOUND names mcp/servers, and CONTROL/NEVER do not -- the MCP-in-Settings spec's method, re-bucketed from NEVER by the Settings sheet's MCP servers group (an ordinary request: the daemon answers list/save/remove synchronously and nothing on the server blocks waiting for a client, so CONTROL is the wrong bucket), recorded here rather than a default", () => {
    expect(SLOT_BOUND).toContain("mcp/servers");
    expect(CONTROL).not.toContain("mcp/servers");
    expect(NEVER).not.toContain("mcp/servers");
  });

  it("SLOT_BOUND names approval/remembered, and CONTROL/NEVER do not -- the T2b brief's re-bucketing, in the same commit as its sender, the Settings sheet's Remembered approvals section (an ordinary request: the daemon answers list/remove synchronously from its pin store, nothing on the server blocks waiting for a client, and it is not approval/respond -- no turn is parked on it -- so CONTROL is the wrong bucket), recorded here rather than a default", () => {
    expect(SLOT_BOUND).toContain("approval/remembered");
    expect(CONTROL).not.toContain("approval/remembered");
    expect(NEVER).not.toContain("approval/remembered");
    // The `approval/` prefix is a name, not a bucket: only `approval/respond` is a control method.
    expect(isControlMethod("approval/remembered")).toBe(false);
    expect(isControlMethod("approval/respond")).toBe(true);
  });

  it("NEVER is exactly the three log/* methods no client path reaches", () => {
    expect([...NEVER]).toEqual(["log/append", "log/eventsBySeq", "log/context"]);
  });

  it("reachableOnTheWire() is exactly SLOT_BOUND ∪ CONTROL, twenty-six methods, disjoint from NEVER", () => {
    const wire = reachableOnTheWire();
    expect(wire.size).toBe(26);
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

describe("the layer-1 walk reaches all SLOT_BOUND methods except blob/get, turn/diff, turn/compact, skill/list, and log/events, and nothing beyond them", () => {
  it("drives a full session lifecycle (paste-to-attach and the mode chip's own toggle included) and collects exactly SLOT_BOUND minus blob/get, turn/diff, turn/compact, skill/list, and log/events from send_request effects", () => {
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

    // paste-to-attach (gui.md §8 item 7, batch G2): `blob/put` on the ordinary slot, then an
    // ordinary submit that carries the resolved attachment -- this is the ONE code path that
    // reaches `blob/put` at all; `blob/get` has none (`SLOT_BOUND`'s own doc: its read path is
    // the `GET /blob/{hash}` HTTP accelerator, never this RPC method), which is exactly why the
    // final assertion below carves it out by name instead of expecting `reached` to cover it.
    state = step(state, {
      type: "paste_image",
      base64: "cGFzdGVk",
      decodedByteLength: 6,
      mime: "image/png",
      width: 2,
      height: 2,
    });
    state = step(state, {
      type: "rpc_reply",
      outcome: {
        ok: true,
        value: { type: "blob_stored", hash: "h1" as never, mime: "image/png", width: 2, height: 2, size: 6 },
      },
    });

    // turn/submit -- an ordinary submit while the slot is free (spec §6.3's table).
    state = step(state, { type: "submit_turn", text: "hi" });
    state = step(state, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "turn_submitted", session: sessionId("s1"), turn: 0 as never } },
    });
    // reducer.ts fix (2026-09-21): this reply is the ACCEPTANCE answer now
    // (docs/design/concurrent-turns.md §2.4), and it frees the slot WITHOUT issuing anything of
    // its own -- the background `session/list` refresh that used to fire here is gone, and the
    // sidebar's row is derived from the event stream instead (`rosterRowFromEvent`; see
    // reducer.test.ts's "the sidebar's row is derived from the event stream" describe block for
    // the full account). So the walk continues straight to `switch_session` with the slot free;
    // `session/list` is still reached, by the entry sequence above and by `close_session`'s own
    // refresh below.
    expect(state.pendingIntent).toBeNull();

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
    state = step(state, { type: "rpc_reply", outcome: { ok: true, value: { type: "sessions", sessions: [] } } });

    // delete_session (gui.md §8 item 8's UI half) -- `session/delete` on the ordinary slot.
    // `close_session` above never navigated away, so s2 is STILL this walk's active session,
    // now closed -- deleting it is the interesting case (`advanceIntent`'s `awaiting_delete`
    // arm), not a bystander row. The list this reply's own `sessions: []` just emptied has
    // nothing to switch to, so the reply falls through to the SAME unsubscribe -> create ->
    // subscribe chain "+ New session" already drives -- all three already-reached SLOT_BOUND
    // methods, so this step's own NEW contribution to `reached` is `session/delete` alone.
    state = step(state, { type: "delete_session", target: sessionId("s2") });
    state = step(state, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "session_deleted", session: sessionId("s2"), seq: 0 as never } },
    });
    state = step(state, { type: "rpc_reply", outcome: { ok: true, value: { type: "unsubscribed", session: sessionId("s2") } } });
    // `mode: "ask"` (via `summaryWithMode`, not the bare `summary()` every earlier step in this
    // walk uses): the mode chip's own toggle, driven just below, needs a REAL mode to toggle
    // against -- `summary()`'s own `null` default (Ruling P7's "not loaded" shape) would make
    // `set_mode` a silent no-op instead.
    const recreated = summaryWithMode({ id: sessionId("s3") });
    state = step(state, { type: "rpc_reply", outcome: { ok: true, value: { type: "session_created", summary: recreated } } });
    state = step(state, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "subscribed", session: sessionId("s3"), from_seq: 0 as never } },
    });
    expect(state.pendingIntent).toBeNull();
    expect(state.mode).toBe("ask");

    // The mode chip's own toggle (permission-modes-plan.md Task 9): `session/setMode` on the
    // ordinary slot -- unlike `blob/get`/`turn/diff`/`turn/compact`/`skill/list`/`log/events`
    // below, this one IS driven directly, the same way `session/delete` above is, now that
    // `runtime/reducer.ts`'s `set_mode` case gives it a real caller.
    state = step(state, { type: "set_mode" });
    expect(state.pendingIntent).toEqual({ kind: "awaiting_set_mode" });
    state = step(state, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "mode_set", session: sessionId("s3"), mode: "plan", pending: false } },
    });
    expect(state.pendingIntent).toBeNull();
    expect(state.mode).toBe("plan");

    // The Settings sheet's key row (docs/design/websearch.md): `websearch/key` on the ordinary
    // slot, asked for its status when the sheet opens. Like `session/setMode` above it IS driven
    // directly (it is not carved out below) -- the `websearch_key` event is its one real caller.
    state = step(state, { type: "websearch_key", action: { action: "status" } });
    expect(state.pendingIntent).toEqual({ kind: "awaiting_websearch_key" });
    state = step(state, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "websearch_key", provider: "tavily", configured: false, source: null } },
    });
    expect(state.pendingIntent).toBeNull();
    expect(state.webSearchKey.status).toEqual({ configured: false, source: null });

    // The Settings sheet's MCP servers group (the MCP-in-Settings spec): `mcp/servers` on the
    // ordinary slot, asked for its list when the sheet opens. Driven directly too -- the
    // `mcp_servers` event is its one real caller.
    state = step(state, { type: "mcp_servers", action: { action: "list" } });
    expect(state.pendingIntent).toEqual({ kind: "awaiting_mcp_servers" });
    state = step(state, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "mcp_servers", path: "/state/mcp.json", servers: [] } },
    });
    expect(state.pendingIntent).toBeNull();
    expect(state.mcpServers).toEqual({ path: "/state/mcp.json", servers: [], notice: null });

    // The Settings sheet's Remembered approvals section (the T2b brief): `approval/remembered` on
    // the ordinary slot, asked for its list when the sheet opens. Driven directly too -- the
    // `remembered_approvals` event is its one real caller.
    state = step(state, { type: "remembered_approvals", action: { action: "list" } });
    expect(state.pendingIntent).toEqual({ kind: "awaiting_remembered_approvals" });
    state = step(state, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "remembered_approvals", path: "/state/mcp/mcp-approvals.json", items: [] } },
    });
    expect(state.pendingIntent).toBeNull();
    expect(state.rememberedApprovals).toEqual({ status: "loaded", items: [], path: "/state/mcp/mcp-approvals.json", error: null });

    // The T1c brief's fork and rewind: `session/fork` on the ordinary slot -- a rewind, so the answer
    // carries the restore -- then the switch to the new session (the source unsubscribed, the fork
    // subscribed: both already-reached methods), then `workspace/undoRestore` from the banner's Undo.
    // Both are driven directly, the same way `approval/remembered` is above: the `fork_session` and
    // `undo_restore` events are their one real callers.
    state = step(state, { type: "fork_session", session: sessionId("s3"), before_turn: 0 as never, restore_files: true });
    expect(state.pendingIntent).toMatchObject({ kind: "awaiting_fork", source: "s3", restoring: true });
    const restore = { session: sessionId("s3"), label: "restore-1", files: [], truncated: false, omitted_files: 0 };
    const forked = summaryWithMode({ id: sessionId("s4"), forked_from: { session: sessionId("s3"), at: 4 as never } });
    state = step(state, { type: "rpc_reply", outcome: { ok: true, value: { type: "session_forked", summary: forked, restored: restore } } });
    state = step(state, { type: "rpc_reply", outcome: { ok: true, value: { type: "unsubscribed", session: sessionId("s3") } } });
    state = step(state, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "subscribed", session: sessionId("s4"), from_seq: 0 as never } },
    });
    expect(state.pendingIntent).toBeNull();
    expect(state.entry.kind === "ready" && state.entry.summary.id).toBe("s4");
    state = step(state, { type: "undo_restore", session: sessionId("s3"), label: "restore-1" });
    expect(state.pendingIntent).toEqual({ kind: "awaiting_undo_restore", fork: "s4" });
    state = step(state, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "workspace_restored", restored: { ...restore, label: "restore-2" } } },
    });
    expect(state.pendingIntent).toBeNull();
    expect(state.forks.restores.get(sessionId("s4"))).toMatchObject({ undone: true, restore: { label: "restore-2" } });

    const reached = new Set(sentRequestMethods);
    // `blob/get` is SLOT_BOUND (it rides the identical protocol shape) but has no client code
    // path THIS walk -- or any other -- ever drives: `runtime/blobs.ts`'s `GET /blob/{hash}`
    // HTTP accelerator owns every image read this client performs (Ruling B3a), so the RPC
    // method itself is reachable only by a server-conformance tool (the REPL), never by this
    // reducer. `turn/diff` is SLOT_BOUND too (diffs-plan.md Task 11) but this walk never
    // dispatches `fetch_turn_diff` -- that is the "View diff" control's own intent, Task 12's
    // file, not exercised by a session-lifecycle walk with no diff panel in it. `turn/compact` is
    // SLOT_BOUND too (compaction-plan.md Task 12) but this walk never dispatches `compact` --
    // that is the `/compact` command's own intent, exercised by `reducer.test.ts`'s own
    // "compact" describe block instead. `skill/list` is SLOT_BOUND too (skills-plan.md Task 11)
    // but no reducer case sends it yet -- the composer's `/` menu that would is Task 16's own
    // file. `log/events` is SLOT_BOUND too (observability-plan.md Task 5) but this walk never
    // dispatches `export_session_log` -- that is the trace pane's own `Session log ⤓` button
    // intent, exercised by `reducer.test.ts`'s own export describe block instead. All FIVE
    // carved out BY NAME, deliberately, rather than silently loosening the assertion.
    // `session/delete`, `session/setMode`, `websearch/key`, `mcp/servers` and `approval/remembered`
    // are NOT carved out: the delete/toggle/key-status/server-list/remembered-list steps above are
    // exactly what drive them (permission-modes-plan.md Task 9 removes the SIXTH carve-out this
    // comment used to name, now that `set_mode` gives `session/setMode` a real caller;
    // docs/design/websearch.md's `websearch_key` event does the same for `websearch/key`, the
    // MCP-in-Settings spec's `mcp_servers` event for `mcp/servers`, and the T2b brief's
    // `remembered_approvals` event for `approval/remembered`).
    const expectedReached = new Set(SLOT_BOUND);
    expectedReached.delete("blob/get");
    expectedReached.delete("turn/diff");
    expectedReached.delete("turn/compact");
    expectedReached.delete("skill/list");
    expectedReached.delete("log/events");
    expect(reached).toEqual(expectedReached);
    // Nothing beyond the fourteen went out as an ORDINARY request, and no CONTROL method was
    // produced by any of the above (none of switch/new/close/submit ever should be).
    for (const method of sentRequestMethods) {
      expect(SLOT_BOUND).toContain(method);
    }
    expect(sentControlMethods).toEqual([]);
  });
});
