// The Settings sheet's "MCP servers" group, from the store's side (the MCP-in-Settings spec, user
// ruling 2026-10-05): one `mcp/servers` request per intent on the ordinary slot, the daemon's
// ANSWER (names, never values) kept in `AppState.mcpServers`, and typed env and header values that
// exist in exactly one place -- the request they were typed for. Driven through the real reducer
// (`update`) with canned replies, no socket and no DOM (Global Constraint 13). The sibling of
// `webSearchKey.test.ts`, with one more property to pin: the sheet asks for this list and the key
// row's status in the same breath, and the slot takes one at a time.
import { describe, expect, it } from "vitest";

import type { Connected } from "./connection";
import {
  INITIAL_MCP_SERVERS,
  MCP_SERVERS_BUSY,
  MCP_SERVERS_NOT_CONNECTED,
  mcpServersAfterReply,
  mcpServersFailureText,
} from "./mcpServers";
import type { AppEvent, AppState, Effect } from "./reducer";
import { initialState, isOrdinarySlotBusy, mcpServersBusy, update } from "./reducer";
import type { Outcome } from "./slot";
import { WEB_SEARCH_KEY_BUSY, WEB_SEARCH_KEY_NOT_CONNECTED } from "./webSearchKey";
import type { McpServerInput } from "../wire/generated/McpServerInput";
import type { McpServerView } from "../wire/generated/McpServerView";
import type { McpServersAction } from "../wire/generated/McpServersAction";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";
import type { RpcError } from "../wire/generated/RpcError";
import type { SessionId } from "../wire/generated/SessionId";
import type { SessionSummary } from "../wire/generated/SessionSummary";

// ---------------------------------------------------------------------------------------
// Fixtures, local to this file (nothing in this codebase shares test fixtures across files).
// ---------------------------------------------------------------------------------------

function connectedFixture(): Connected {
  return {
    capabilities: { served: ["models", "sessions", "event_stream", "turn_execution"], not_yet_served: [] },
    protocolVersion: 25,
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

function view(overrides: Partial<McpServerView> = {}): McpServerView {
  return {
    name: "searxng",
    scope: "user",
    overridden_by: null,
    command: "npx",
    args: ["-y", "mcp-searxng"],
    url: null,
    env_keys: ["SEARXNG_URL"],
    header_keys: [],
    problem: null,
    ...overrides,
  };
}

const PATH = "/Users/me/.hephaestus/mcp.json";

function roster(servers: readonly McpServerView[], path = PATH): Outcome {
  return ok({ type: "mcp_servers", path, servers: [...servers] });
}

function keyStatus(configured: boolean): Outcome {
  return ok({ type: "websearch_key", provider: "tavily", configured, source: configured ? "file" : null });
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
 * leaked secret would be found by. */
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

/** The one `mcp/servers` request an effect list holds, as `{ method, params }`. */
function request(method: string, params: unknown): Effect {
  return { type: "send_request", body: { method, params } } as unknown as Effect;
}

const SECRET_ENV = "hunter2-ENVSECRET-0123456789";
const SECRET_HEADER = "Bearer sk-HEADERSECRET-abcdef";

const SAVE_SERVER: McpServerInput = {
  command: "npx",
  args: ["-y", "mcp-searxng"],
  env: { SEARXNG_URL: SECRET_ENV, KEPT: null },
  url: null,
  headers: {},
};

const SAVE_URL_SERVER: McpServerInput = {
  command: null,
  args: [],
  env: {},
  url: "https://example.com/mcp",
  headers: { Authorization: SECRET_HEADER },
};

const LIST: McpServersAction = { action: "list" };
const SAVE: McpServersAction = { action: "save", name: "searxng", server: SAVE_SERVER };
const REMOVE: McpServersAction = { action: "remove", name: "searxng" };

// ---------------------------------------------------------------------------------------
// The scan itself is only worth trusting if it can find something.
// ---------------------------------------------------------------------------------------

describe("reaches (the leak detector the tests below rely on)", () => {
  it("finds a string inside objects, arrays, Maps, Sets and class instances, and nothing in their absence", () => {
    class Holder {
      private readonly hidden = ["x", { deep: SECRET_ENV }];
    }
    expect(reaches({ a: [{ b: SECRET_ENV }] }, SECRET_ENV)).toBe(true);
    expect(reaches(new Map([["k", new Set([SECRET_ENV])]]), SECRET_ENV)).toBe(true);
    expect(reaches(new Holder(), SECRET_ENV)).toBe(true);
    expect(reaches({ a: [{ b: "nothing" }], c: new Map(), d: 7, e: null }, SECRET_ENV)).toBe(false);
  });

  it("is not defeated by a cycle", () => {
    const loop: Record<string, unknown> = { name: "loop" };
    loop.self = loop;
    expect(reaches(loop, SECRET_ENV)).toBe(false);
  });
});

// ---------------------------------------------------------------------------------------
// The three requests, on the ordinary slot.
// ---------------------------------------------------------------------------------------

describe("mcp_servers -- the Settings sheet's three requests", () => {
  it("starts with nothing known and nothing to say", () => {
    expect(initialState().mcpServers).toEqual({ path: null, servers: null, notice: null });
    expect(INITIAL_MCP_SERVERS).toEqual({ path: null, servers: null, notice: null });
    expect(initialState().queuedMcpList).toBe(false);
  });

  it("list: one mcp/servers request, action list, on the ordinary slot", () => {
    const run = stepper(readyState());
    const effects = run.send({ type: "mcp_servers", action: LIST });
    expect(effects).toEqual([request("mcp/servers", { action: "list" })]);
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_mcp_servers" });
    expect(isOrdinarySlotBusy(run.state())).toBe(true);
  });

  it("save: the name and the whole definition go out exactly as given, null-keeps included, in one request", () => {
    const run = stepper(readyState());
    const effects = run.send({ type: "mcp_servers", action: SAVE });
    expect(effects).toEqual([request("mcp/servers", { action: "save", name: "searxng", server: SAVE_SERVER })]);
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_mcp_servers" });
    // The `null` that means "keep the stored value" survives the trip as a JSON null, not a
    // dropped key and not an empty string.
    const line = wire(effects)[0] ?? "";
    expect(line).toContain('"KEPT":null');
  });

  it("save of an HTTP server: the url and the headers go out as given", () => {
    const run = stepper(readyState());
    const effects = run.send({ type: "mcp_servers", action: { action: "save", name: "docs", server: SAVE_URL_SERVER } });
    expect(effects).toEqual([request("mcp/servers", { action: "save", name: "docs", server: SAVE_URL_SERVER })]);
  });

  it("remove: one mcp/servers request, action remove, naming the server", () => {
    const run = stepper(readyState());
    const effects = run.send({ type: "mcp_servers", action: REMOVE });
    expect(effects).toEqual([request("mcp/servers", { action: "remove", name: "searxng" })]);
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_mcp_servers" });
  });

  it("works with no model provider configured: the group has nothing to do with the model roster", () => {
    const run = stepper(initialState());
    run.send({ type: "connection_status", status: { type: "connected" } });
    run.send({ type: "connected", connected: connectedFixture() });
    run.send({ type: "rpc_reply", outcome: ok({ type: "models", models: [] }) });
    expect(run.state().entry.kind).toBe("no_provider");
    const effects = run.send({ type: "mcp_servers", action: LIST });
    expect(effects).toHaveLength(1);
  });

  it("an answer is kept whole -- the path and every server, in the daemon's order -- and frees the slot", () => {
    const servers = [
      view({ name: "docs", scope: "project", command: null, args: [], url: "https://example.com/mcp", env_keys: [], header_keys: ["Authorization"] }),
      view({ name: "searxng" }),
      view({ name: "searxng", scope: "flag", overridden_by: null }),
    ];
    const run = stepper(readyState());
    run.send({ type: "mcp_servers", action: LIST });
    const effects = run.send({ type: "rpc_reply", outcome: roster(servers) });
    expect(effects).toEqual([]);
    expect(run.state().mcpServers).toEqual({ path: PATH, servers, notice: null });
    expect(run.state().pendingIntent).toBeNull();
    expect(isOrdinarySlotBusy(run.state())).toBe(false);
  });

  it("an answer to save or remove REPLACES the list, never merging into it", () => {
    const run = stepper(readyState());
    run.send({ type: "mcp_servers", action: LIST });
    run.send({ type: "rpc_reply", outcome: roster([view({ name: "a" }), view({ name: "b" })]) });
    run.send({ type: "mcp_servers", action: REMOVE });
    run.send({ type: "rpc_reply", outcome: roster([view({ name: "b" })], "/elsewhere/mcp.json") });
    expect(run.state().mcpServers.servers?.map((server) => server.name)).toEqual(["b"]);
    expect(run.state().mcpServers.path).toBe("/elsewhere/mcp.json");
  });

  it("a new request clears the old notice at once, and an answer leaves none", () => {
    const run = stepper(readyState());
    run.send({ type: "mcp_servers", action: SAVE });
    run.send({ type: "rpc_reply", outcome: refusal("could not write the file") });
    expect(run.state().mcpServers.notice).toBe("could not write the file");
    run.send({ type: "mcp_servers", action: LIST });
    expect(run.state().mcpServers.notice).toBeNull();
    run.send({ type: "rpc_reply", outcome: roster([view()]) });
    expect(run.state().mcpServers.notice).toBeNull();
  });
});

describe("mcpServersAfterReply (pure)", () => {
  const KNOWN = { path: PATH, servers: [view()], notice: null };

  it("an answer replaces path and servers whole and clears the notice", () => {
    const next = mcpServersAfterReply({ ...KNOWN, notice: "stale" }, roster([], "/other/mcp.json"));
    expect(next).toEqual({ path: "/other/mcp.json", servers: [], notice: null });
  });

  it("a failure keeps the roster that was known and names the failure", () => {
    expect(mcpServersAfterReply(KNOWN, refusal("no such server"))).toEqual({ ...KNOWN, notice: "no such server" });
  });

  it("a failure before any answer leaves the roster unknown, not empty", () => {
    expect(mcpServersAfterReply(INITIAL_MCP_SERVERS, refusal("not implemented yet"))).toEqual({
      path: null,
      servers: null,
      notice: "not implemented yet",
    });
  });

  it("an answer that is not a server list keeps the roster and says so", () => {
    expect(mcpServersAfterReply(KNOWN, keyStatus(true))).toEqual({
      ...KNOWN,
      notice: "The daemon answered with something other than a server list.",
    });
  });

  it("an error with no text still says something, and the text is trimmed", () => {
    expect(mcpServersFailureText({ code: 1, message: "   ", data: null })).toBe("The daemon refused the request.");
    expect(mcpServersFailureText({ code: 1, message: "  bad name \n", data: null })).toBe("bad name");
  });
});

// ---------------------------------------------------------------------------------------
// Failures: the sheet's own sentence, never the transcript.
// ---------------------------------------------------------------------------------------

describe("mcp_servers -- a request that fails", () => {
  it("shows the daemon's own text in the notice, keeps the roster it had, frees the slot, and puts nothing in the transcript", () => {
    const run = stepper(readyState());
    run.send({ type: "mcp_servers", action: LIST });
    run.send({ type: "rpc_reply", outcome: roster([view()]) });
    const chatBefore = run.state().chat.length();

    run.send({ type: "mcp_servers", action: SAVE });
    run.send({ type: "rpc_reply", outcome: refusal("could not write /Users/me/.hephaestus/mcp.json: permission denied") });

    expect(run.state().mcpServers).toEqual({
      path: PATH,
      servers: [view()],
      notice: "could not write /Users/me/.hephaestus/mcp.json: permission denied",
    });
    expect(run.state().pendingIntent).toBeNull();
    expect(run.state().chat.length()).toBe(chatBefore);
  });

  it("an answer that is not a server list frees the slot with a notice", () => {
    const run = stepper(readyState());
    run.send({ type: "mcp_servers", action: LIST });
    run.send({ type: "rpc_reply", outcome: ok({ type: "unsubscribed", session: "s1" as SessionId }) });
    expect(run.state().pendingIntent).toBeNull();
    expect(run.state().mcpServers.notice).toBe("The daemon answered with something other than a server list.");
    expect(run.state().mcpServers.servers).toBeNull();
  });

  it("a connection that drops with the request in flight frees the slot and keeps what was known", () => {
    const run = stepper(readyState());
    run.send({ type: "mcp_servers", action: LIST });
    run.send({ type: "rpc_reply", outcome: roster([view()]) });
    run.send({ type: "mcp_servers", action: SAVE });
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_mcp_servers" });

    run.send({ type: "connection_status", status: { type: "offline" } });

    expect(run.state().pendingIntent).toBeNull();
    expect(run.state().mcpServers).toEqual({ path: PATH, servers: [view()], notice: null });
    expect(reaches(run.state(), SECRET_ENV)).toBe(false);
  });
});

// ---------------------------------------------------------------------------------------
// Refusals: the same one-request-at-a-time rule every ordinary request lives under.
// ---------------------------------------------------------------------------------------

describe("mcp_servers -- a request that cannot be sent", () => {
  it("is refused, never queued, while another request holds the slot, and the other request is undisturbed", () => {
    const run = stepper(readyState());
    run.send({ type: "compact" });
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_compact" });

    const effects = run.send({ type: "mcp_servers", action: SAVE });

    expect(effects).toEqual([]);
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_compact" });
    expect(run.state().mcpServers.notice).toBe(MCP_SERVERS_BUSY);
    expect(run.state().queuedMcpList).toBe(false);
    expect(reaches(run.state(), SECRET_ENV)).toBe(false);
  });

  it("is refused while a turn/submit holds the slot", () => {
    const run = stepper(readyState());
    run.send({ type: "submit_turn", text: "hello" });
    expect(run.state().turn).toBe("running");
    for (const action of [LIST, SAVE, REMOVE]) {
      expect(run.send({ type: "mcp_servers", action })).toEqual([]);
      expect(run.state().mcpServers.notice).toBe(MCP_SERVERS_BUSY);
    }
  });

  it("is refused with the not-connected sentence when there is no connection, and nothing is sent or kept", () => {
    const run = stepper(readyState());
    run.send({ type: "connection_status", status: { type: "offline" } });
    for (const action of [LIST, SAVE, REMOVE]) {
      expect(run.send({ type: "mcp_servers", action })).toEqual([]);
      expect(run.state().mcpServers.notice).toBe(MCP_SERVERS_NOT_CONNECTED);
      expect(run.state().pendingIntent).toBeNull();
      expect(run.state().queuedMcpList).toBe(false);
    }
    expect(reaches(run.state(), SECRET_ENV)).toBe(false);
  });

  it("is refused before the handshake too", () => {
    const run = stepper(initialState());
    expect(run.send({ type: "mcp_servers", action: LIST })).toEqual([]);
    expect(run.state().mcpServers.notice).toBe(MCP_SERVERS_NOT_CONNECTED);
  });

  it("says what the key row says about the same two facts: one sentence each, on the one sheet", () => {
    expect(MCP_SERVERS_NOT_CONNECTED).toBe(WEB_SEARCH_KEY_NOT_CONNECTED);
    expect(MCP_SERVERS_BUSY).toBe(WEB_SEARCH_KEY_BUSY);
  });

  it("mcpServersBusy is exactly the reducer's own refusal: the buttons are disabled when, and only when, a request would be refused", () => {
    const free = readyState();
    expect(mcpServersBusy(free)).toBe(false);

    const holding = stepper(readyState());
    holding.send({ type: "mcp_servers", action: LIST });
    expect(mcpServersBusy(holding.state())).toBe(true);

    const keyHolding = stepper(readyState());
    keyHolding.send({ type: "websearch_key", action: { action: "status" } });
    expect(mcpServersBusy(keyHolding.state())).toBe(true);

    const submitting = stepper(readyState());
    submitting.send({ type: "submit_turn", text: "hello" });
    expect(mcpServersBusy(submitting.state())).toBe(true);

    const offline = stepper(readyState());
    offline.send({ type: "connection_status", status: { type: "offline" } });
    expect(mcpServersBusy(offline.state())).toBe(true);

    const starting = stepper(initialState());
    starting.send({ type: "connection_status", status: { type: "connected" } });
    starting.send({ type: "connected", connected: connectedFixture() });
    expect(starting.state().entry.kind).toBe("awaiting_models");
    expect(mcpServersBusy(starting.state())).toBe(true);

    // `save` is never deferred or dropped, so for it the button's state IS the reducer's decision.
    for (const state of [free, holding.state(), keyHolding.state(), submitting.state(), offline.state(), starting.state()]) {
      const [, effects] = update(state, { type: "mcp_servers", action: SAVE });
      expect(effects.length === 0, `busy=${String(mcpServersBusy(state))}`).toBe(mcpServersBusy(state));
    }
  });
});

// ---------------------------------------------------------------------------------------
// One slot, two questions: the sheet asks the key row's status and this list when it opens.
// ---------------------------------------------------------------------------------------

describe("mcp_servers -- the list the sheet asks for right behind the key row's status", () => {
  /** What `ui/App.tsx`'s `openPanel` does when Settings opens, in its order. */
  function openSettings(run: ReturnType<typeof stepper>): Effect[] {
    return [
      ...run.send({ type: "websearch_key", action: { action: "status" } }),
      ...run.send({ type: "mcp_servers", action: LIST }),
    ];
  }

  it("goes out the moment the key row's reply lands: one request at a time, both answered, no refusal shown", () => {
    const run = stepper(readyState());

    const opening = openSettings(run);

    // Only the key row's request is on the wire; the list waits, with no notice for either row.
    expect(opening).toEqual([request("websearch/key", { action: "status" })]);
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_websearch_key" });
    expect(run.state().queuedMcpList).toBe(true);
    expect(run.state().mcpServers.notice).toBeNull();
    expect(run.state().webSearchKey.notice).toBeNull();
    expect(mcpServersBusy(run.state())).toBe(true);

    // The key row's reply is folded, and the same step sends the list.
    const afterKey = run.send({ type: "rpc_reply", outcome: keyStatus(true) });
    expect(afterKey).toEqual([request("mcp/servers", { action: "list" })]);
    expect(run.state().webSearchKey.status).toEqual({ configured: true, source: "file" });
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_mcp_servers" });
    expect(run.state().queuedMcpList).toBe(false);
    expect(mcpServersBusy(run.state())).toBe(true);

    // The list's reply frees the slot, and nothing else is left to send.
    const afterList = run.send({ type: "rpc_reply", outcome: roster([view()]) });
    expect(afterList).toEqual([]);
    expect(run.state().mcpServers).toEqual({ path: PATH, servers: [view()], notice: null });
    expect(run.state().pendingIntent).toBeNull();
    expect(mcpServersBusy(run.state())).toBe(false);
  });

  it("still goes out when the key row's request failed: the two rows fail independently", () => {
    const run = stepper(readyState());
    openSettings(run);
    const afterKey = run.send({ type: "rpc_reply", outcome: refusal("the credentials file is unreadable") });
    expect(afterKey).toEqual([request("mcp/servers", { action: "list" })]);
    expect(run.state().webSearchKey.notice).toBe("the credentials file is unreadable");
    run.send({ type: "rpc_reply", outcome: roster([]) });
    expect(run.state().mcpServers).toEqual({ path: PATH, servers: [], notice: null });
  });

  it("does not make a later key reply send a second list", () => {
    const run = stepper(readyState());
    openSettings(run);
    run.send({ type: "rpc_reply", outcome: keyStatus(false) });
    run.send({ type: "rpc_reply", outcome: roster([]) });
    run.send({ type: "websearch_key", action: { action: "status" } });
    const effects = run.send({ type: "rpc_reply", outcome: keyStatus(false) });
    expect(effects).toEqual([]);
    expect(run.state().queuedMcpList).toBe(false);
  });

  it("a list asked for while an mcp/servers request is in flight is dropped: that reply is the whole roster", () => {
    const run = stepper(readyState());
    run.send({ type: "mcp_servers", action: SAVE });
    const effects = run.send({ type: "mcp_servers", action: LIST });
    expect(effects).toEqual([]);
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_mcp_servers" });
    expect(run.state().queuedMcpList).toBe(false);
    expect(run.state().mcpServers.notice).toBeNull();
  });

  it("only a list waits: a save or a remove asked for behind the key row's request is refused as busy, and nothing is parked", () => {
    for (const action of [SAVE, REMOVE]) {
      const run = stepper(readyState());
      run.send({ type: "websearch_key", action: { action: "status" } });
      const effects = run.send({ type: "mcp_servers", action });
      expect(effects).toEqual([]);
      expect(run.state().queuedMcpList).toBe(false);
      expect(run.state().mcpServers.notice).toBe(MCP_SERVERS_BUSY);
      expect(reaches(run.state(), SECRET_ENV)).toBe(false);
      // The key row's reply releases nothing.
      expect(run.send({ type: "rpc_reply", outcome: keyStatus(false) })).toEqual([]);
    }
  });

  it("a list asked for behind some OTHER request is refused, not deferred: the wait is for the sheet's own pair only", () => {
    const run = stepper(readyState());
    run.send({ type: "compact" });
    const effects = run.send({ type: "mcp_servers", action: LIST });
    expect(effects).toEqual([]);
    expect(run.state().queuedMcpList).toBe(false);
    expect(run.state().mcpServers.notice).toBe(MCP_SERVERS_BUSY);
  });

  it("with a turn running, both rows are refused with the busy sentence and nothing waits", () => {
    const run = stepper(readyState());
    run.send({ type: "submit_turn", text: "hello" });
    expect(openSettings(run)).toEqual([]);
    expect(run.state().webSearchKey.notice).toBe(WEB_SEARCH_KEY_BUSY);
    expect(run.state().mcpServers.notice).toBe(MCP_SERVERS_BUSY);
    expect(run.state().queuedMcpList).toBe(false);
  });

  it("offline, both rows are refused with the not-connected sentence and nothing waits", () => {
    const run = stepper(readyState());
    run.send({ type: "connection_status", status: { type: "offline" } });
    expect(openSettings(run)).toEqual([]);
    expect(run.state().webSearchKey.notice).toBe(WEB_SEARCH_KEY_NOT_CONNECTED);
    expect(run.state().mcpServers.notice).toBe(MCP_SERVERS_NOT_CONNECTED);
    expect(run.state().queuedMcpList).toBe(false);
  });

  it("a connection that drops while the list waits forgets the wait, and the slot is free again", () => {
    const run = stepper(readyState());
    openSettings(run);
    expect(run.state().queuedMcpList).toBe(true);
    run.send({ type: "connection_status", status: { type: "offline" } });
    expect(run.state().queuedMcpList).toBe(false);
    expect(run.state().pendingIntent).toBeNull();
  });
});

// ---------------------------------------------------------------------------------------
// THE VALUES NEVER PERSIST (the spec's secrets rules).
// ---------------------------------------------------------------------------------------

describe("typed env and header values live only in the request they were typed for", () => {
  const SECRETS = [SECRET_ENV, SECRET_HEADER];

  it("save: each value is in the one outbound request exactly once and nowhere in the state, before or after any reply", () => {
    for (const [server, secret] of [
      [SAVE_SERVER, SECRET_ENV],
      [SAVE_URL_SERVER, SECRET_HEADER],
    ] as const) {
      const run = stepper(readyState());
      const effects = run.send({ type: "mcp_servers", action: { action: "save", name: "x", server } });

      // In exactly one place: the single request on its way out.
      const lines = wire(effects);
      expect(lines).toHaveLength(1);
      expect(lines[0]?.split(secret)).toHaveLength(2); // present once
      // Nowhere in the store while the request is in flight...
      expect(reaches(run.state(), secret)).toBe(false);
      expect(reaches(run.state().pendingIntent, "SECRET")).toBe(false);

      // ...nor after a success.
      run.send({ type: "rpc_reply", outcome: roster([view({ name: "x", env_keys: ["SEARXNG_URL", "KEPT"] })]) });
      expect(reaches(run.state(), secret)).toBe(false);
    }
  });

  it("save that fails: no value is in any notice, chat item or pending intent afterwards", () => {
    const run = stepper(readyState());
    run.send({ type: "mcp_servers", action: SAVE });
    run.send({ type: "rpc_reply", outcome: refusal("a server needs exactly one of command and url") });
    for (const secret of SECRETS) {
      expect(reaches(run.state(), secret)).toBe(false);
    }
    expect(reaches(run.state(), "ENVSECRET")).toBe(false);
    expect(reaches(run.state(), "HEADERSECRET")).toBe(false);
  });

  it("save that is refused locally: the values are not parked anywhere to be retried", () => {
    const run = stepper(readyState());
    run.send({ type: "compact" });
    run.send({ type: "mcp_servers", action: { action: "save", name: "x", server: { ...SAVE_URL_SERVER, env: { A: SECRET_ENV } } } });
    // The compaction replies; nothing is left over to resend.
    const effects = run.send({
      type: "rpc_reply",
      outcome: ok({ type: "compacted", session: "s1" as SessionId, outcome: { outcome: "nothing_to_do" } }),
    });
    for (const secret of SECRETS) {
      expect(wire(effects).join("")).not.toContain(secret);
      expect(reaches(run.state(), secret)).toBe(false);
    }
  });

  it("the whole flow leaves no trace: list, save, remove, in and out", () => {
    const run = stepper(readyState());
    run.send({ type: "mcp_servers", action: LIST });
    run.send({ type: "rpc_reply", outcome: roster([view()]) });
    run.send({ type: "mcp_servers", action: SAVE });
    run.send({ type: "rpc_reply", outcome: roster([view()]) });
    run.send({ type: "mcp_servers", action: { action: "save", name: "docs", server: SAVE_URL_SERVER } });
    run.send({ type: "rpc_reply", outcome: roster([view(), view({ name: "docs" })]) });
    run.send({ type: "mcp_servers", action: REMOVE });
    run.send({ type: "rpc_reply", outcome: roster([view({ name: "docs" })]) });
    for (const secret of SECRETS) {
      expect(reaches(run.state(), secret)).toBe(false);
    }
    expect(run.state().mcpServers.servers?.map((server) => server.name)).toEqual(["docs"]);
  });
});
