// The Settings sheet's "Remembered approvals" section (the T2b brief, 2026-10-06): one
// `approval/remembered` request per intent on the ordinary slot, the daemon's ANSWER (the whole list
// every time) kept in `AppState.rememberedApprovals`, and an entry's opaque `id` that exists in
// exactly one place -- the `remove` request it was sent back in. Driven through the real reducer
// (`update`) with canned replies, no socket and no DOM (Global Constraint 13). The sibling of
// `mcpServers.test.ts`, with the same property to pin: the sheet asks this list, the MCP list and
// the key row's status in the same breath, and the slot takes one at a time.
import { describe, expect, it } from "vitest";

import type { Connected } from "./connection";
import {
  INITIAL_REMEMBERED_APPROVALS,
  REMEMBERED_APPROVALS_BUSY,
  REMEMBERED_APPROVALS_NOT_CONNECTED,
  rememberedApprovalsAfterReply,
  rememberedApprovalsFailureText,
} from "./rememberedApprovals";
import type { AppEvent, AppState, Effect } from "./reducer";
import { initialState, isOrdinarySlotBusy, mcpServersBusy, rememberedApprovalsBusy, update } from "./reducer";
import type { Outcome } from "./slot";
import { WEB_SEARCH_KEY_BUSY, WEB_SEARCH_KEY_NOT_CONNECTED } from "./webSearchKey";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";
import type { RememberedApproval } from "../wire/generated/RememberedApproval";
import type { RememberedApprovalsAction } from "../wire/generated/RememberedApprovalsAction";
import type { RpcError } from "../wire/generated/RpcError";
import type { SessionId } from "../wire/generated/SessionId";
import type { SessionSummary } from "../wire/generated/SessionSummary";

// ---------------------------------------------------------------------------------------
// Fixtures, local to this file (nothing in this codebase shares test fixtures across files).
// ---------------------------------------------------------------------------------------

function connectedFixture(): Connected {
  return {
    capabilities: { served: ["models", "sessions", "event_stream", "turn_execution", "approvals"], not_yet_served: [] },
    protocolVersion: 27,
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

function entry(overrides: Partial<RememberedApproval> = {}): RememberedApproval {
  return { id: "bash:1", kind: "bash", label: "git push", project: "/repo", pinned_at: 1_000, ...overrides };
}

const PATH = "/Users/me/.hephaestus/mcp/mcp-approvals.json";

function list(items: readonly RememberedApproval[], path = PATH): Outcome {
  return ok({ type: "remembered_approvals", path, items: [...items] });
}

function keyStatus(configured: boolean): Outcome {
  return ok({ type: "websearch_key", provider: "tavily", configured, source: configured ? "file" : null });
}

function mcpRoster(): Outcome {
  return ok({ type: "mcp_servers", path: "/Users/me/.hephaestus/mcp.json", servers: [] });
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
 * runtime barrier), array elements, and the keys and values of every `Map` and `Set`. */
function reaches(value: unknown, needle: string, seen: Set<unknown> = new Set()): boolean {
  if (typeof value === "string") {
    return value.includes(needle);
  }
  if (typeof value !== "object" || value === null || seen.has(value)) {
    return false;
  }
  seen.add(value);
  if (value instanceof Map) {
    return [...value].some(([key, item]) => reaches(key, needle, seen) || reaches(item, needle, seen));
  }
  if (value instanceof Set) {
    return [...value].some((item) => reaches(item, needle, seen));
  }
  return Object.values(value).some((item) => reaches(item, needle, seen));
}

/** The one `approval/remembered` request an effect list holds, as `{ method, params }`. */
function request(method: string, params: unknown): Effect {
  return { type: "send_request", body: { method, params } } as unknown as Effect;
}

const LIST: RememberedApprovalsAction = { action: "list" };
const REMOVE: RememberedApprovalsAction = { action: "remove", id: "bash:1" };

/** What `ui/App.tsx`'s `openPanel` does when Settings opens, in its order. */
function openSettings(run: ReturnType<typeof stepper>): Effect[] {
  return [
    ...run.send({ type: "websearch_key", action: { action: "status" } }),
    ...run.send({ type: "mcp_servers", action: { action: "list" } }),
    ...run.send({ type: "remembered_approvals", action: LIST }),
  ];
}

// ---------------------------------------------------------------------------------------
// The two requests, on the ordinary slot.
// ---------------------------------------------------------------------------------------

describe("remembered_approvals -- the Settings section's two requests", () => {
  it("starts with nothing known and nothing to say", () => {
    expect(initialState().rememberedApprovals).toEqual({ status: "idle", items: [], path: "", error: null });
    expect(INITIAL_REMEMBERED_APPROVALS).toEqual({ status: "idle", items: [], path: "", error: null });
    expect(initialState().queuedRememberedList).toBe(false);
  });

  it("list: one approval/remembered request, action list, on the ordinary slot", () => {
    const run = stepper(readyState());
    const effects = run.send({ type: "remembered_approvals", action: LIST });
    expect(effects).toEqual([request("approval/remembered", { action: "list" })]);
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_remembered_approvals" });
    expect(isOrdinarySlotBusy(run.state())).toBe(true);
  });

  it("remove: one approval/remembered request, action remove, carrying the id", () => {
    const run = stepper(readyState());
    const effects = run.send({ type: "remembered_approvals", action: REMOVE });
    expect(effects).toEqual([request("approval/remembered", { action: "remove", id: "bash:1" })]);
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_remembered_approvals" });
  });

  it("the id is opaque: it goes out byte for byte, however odd, and is in nothing but that one request", () => {
    // Nothing parses it, so what it holds is nobody's business: NUL, quotes, braces, a path, JSON.
    const odd = 'bash:/repo with spaces\u0000git\u0000push "{\\"x\\": 1}" ~/‮';
    const run = stepper(readyState());
    const effects = run.send({ type: "remembered_approvals", action: { action: "remove", id: odd } });
    expect(effects).toEqual([request("approval/remembered", { action: "remove", id: odd })]);
    // The reducer holds it nowhere: not in the pending intent, not in the section's state, not in
    // the transcript.
    expect(reaches(run.state(), odd)).toBe(false);
    // ...and not after the answer either, since the answer is the daemon's list, which no longer has it.
    run.send({ type: "rpc_reply", outcome: list([]) });
    expect(reaches(run.state(), odd)).toBe(false);
  });

  it("works with no model provider configured: the section has nothing to do with the model roster", () => {
    const run = stepper(initialState());
    run.send({ type: "connection_status", status: { type: "connected" } });
    run.send({ type: "connected", connected: connectedFixture() });
    run.send({ type: "rpc_reply", outcome: ok({ type: "models", models: [] }) });
    expect(run.state().entry.kind).toBe("no_provider");
    expect(run.send({ type: "remembered_approvals", action: LIST })).toHaveLength(1);
  });

  it("an answer is kept whole -- the path and every entry, in the daemon's order -- and frees the slot", () => {
    const items = [
      entry({ id: "b1", label: "git push" }),
      entry({ id: "b2", label: "npm run dev" }),
      entry({ id: "w1", kind: "webfetch", label: "example.com", project: null }),
      entry({ id: "s1", kind: "websearch", label: "Tavily web search", project: null }),
    ];
    const run = stepper(readyState());
    run.send({ type: "remembered_approvals", action: LIST });
    const effects = run.send({ type: "rpc_reply", outcome: list(items) });
    expect(effects).toEqual([]);
    expect(run.state().rememberedApprovals).toEqual({ status: "loaded", items, path: PATH, error: null });
    expect(run.state().pendingIntent).toBeNull();
    expect(isOrdinarySlotBusy(run.state())).toBe(false);
    expect(rememberedApprovalsBusy(run.state())).toBe(false);
  });

  it("an answer to remove REPLACES the list, never merging into it", () => {
    const run = stepper(readyState());
    run.send({ type: "remembered_approvals", action: LIST });
    run.send({ type: "rpc_reply", outcome: list([entry({ id: "a" }), entry({ id: "b" })]) });
    run.send({ type: "remembered_approvals", action: { action: "remove", id: "a" } });
    run.send({ type: "rpc_reply", outcome: list([entry({ id: "b" })], "/elsewhere/mcp-approvals.json") });
    expect(run.state().rememberedApprovals.items.map((item) => item.id)).toEqual(["b"]);
    expect(run.state().rememberedApprovals.path).toBe("/elsewhere/mcp-approvals.json");
  });

  it("removing the last entry leaves a LOADED, empty list -- the section's empty text, not its unknown state", () => {
    const run = stepper(readyState());
    run.send({ type: "remembered_approvals", action: LIST });
    run.send({ type: "rpc_reply", outcome: list([entry()]) });
    run.send({ type: "remembered_approvals", action: REMOVE });
    run.send({ type: "rpc_reply", outcome: list([]) });
    expect(run.state().rememberedApprovals).toEqual({ status: "loaded", items: [], path: PATH, error: null });
  });

  it("a daemon with no store answers an empty path and an empty list, and that is kept as the answer", () => {
    const run = stepper(readyState());
    run.send({ type: "remembered_approvals", action: LIST });
    run.send({ type: "rpc_reply", outcome: list([], "") });
    expect(run.state().rememberedApprovals).toEqual({ status: "loaded", items: [], path: "", error: null });
  });

  it("a new request clears the old error at once, and an answer leaves none", () => {
    const run = stepper(readyState());
    run.send({ type: "remembered_approvals", action: REMOVE });
    run.send({ type: "rpc_reply", outcome: refusal("nothing is remembered under that id") });
    expect(run.state().rememberedApprovals.error).toBe("nothing is remembered under that id");
    run.send({ type: "remembered_approvals", action: LIST });
    expect(run.state().rememberedApprovals.error).toBeNull();
    run.send({ type: "rpc_reply", outcome: list([entry()]) });
    expect(run.state().rememberedApprovals.error).toBeNull();
  });
});

describe("rememberedApprovalsAfterReply (pure)", () => {
  const KNOWN = { status: "loaded" as const, items: [entry()], path: PATH, error: null };

  it("an answer replaces items and path whole, marks the list loaded and clears the error", () => {
    const next = rememberedApprovalsAfterReply({ ...KNOWN, error: "stale" }, list([], "/other/mcp-approvals.json"));
    expect(next).toEqual({ status: "loaded", items: [], path: "/other/mcp-approvals.json", error: null });
  });

  it("the first answer takes the list from idle to loaded", () => {
    expect(rememberedApprovalsAfterReply(INITIAL_REMEMBERED_APPROVALS, list([entry()]))).toEqual({ status: "loaded", items: [entry()], path: PATH, error: null });
  });

  it("a failure keeps the list that was known and names the failure", () => {
    expect(rememberedApprovalsAfterReply(KNOWN, refusal("nothing is remembered under that id"))).toEqual({
      ...KNOWN,
      error: "nothing is remembered under that id",
    });
  });

  it("a failure before any answer leaves the list unknown, not empty", () => {
    expect(rememberedApprovalsAfterReply(INITIAL_REMEMBERED_APPROVALS, refusal("not served"))).toEqual({
      status: "idle",
      items: [],
      path: "",
      error: "not served",
    });
  });

  it("an answer that is not a list keeps the list and says so", () => {
    expect(rememberedApprovalsAfterReply(KNOWN, keyStatus(true))).toEqual({
      ...KNOWN,
      error: "The daemon answered with something other than a list of remembered approvals.",
    });
  });

  it("an error with no text still says something, and the text is trimmed", () => {
    expect(rememberedApprovalsFailureText({ code: 1, message: "   ", data: null })).toBe("The daemon refused the request.");
    expect(rememberedApprovalsFailureText({ code: 1, message: "  no such entry \n", data: null })).toBe("no such entry");
  });
});

// ---------------------------------------------------------------------------------------
// Failures: the section's own sentence, never the transcript.
// ---------------------------------------------------------------------------------------

describe("remembered_approvals -- a request that fails", () => {
  it("shows the daemon's own text, keeps the list it had, frees the slot, and puts nothing in the transcript", () => {
    const run = stepper(readyState());
    run.send({ type: "remembered_approvals", action: LIST });
    run.send({ type: "rpc_reply", outcome: list([entry()]) });
    const chatBefore = run.state().chat.length();

    // A remove of an id the store does not have: the one failure a person will meet.
    run.send({ type: "remembered_approvals", action: { action: "remove", id: "gone" } });
    run.send({ type: "rpc_reply", outcome: refusal('nothing is remembered under the id "gone"') });

    expect(run.state().rememberedApprovals).toEqual({
      status: "loaded",
      items: [entry()],
      path: PATH,
      error: 'nothing is remembered under the id "gone"',
    });
    expect(run.state().pendingIntent).toBeNull();
    expect(run.state().chat.length()).toBe(chatBefore);
  });

  it("an answer that is not a list frees the slot with an error", () => {
    const run = stepper(readyState());
    run.send({ type: "remembered_approvals", action: LIST });
    run.send({ type: "rpc_reply", outcome: ok({ type: "unsubscribed", session: "s1" as SessionId }) });
    expect(run.state().pendingIntent).toBeNull();
    expect(run.state().rememberedApprovals.error).toBe("The daemon answered with something other than a list of remembered approvals.");
    expect(run.state().rememberedApprovals.status).toBe("idle");
  });

  it("a connection that drops with the request in flight frees the slot and keeps what was known", () => {
    const run = stepper(readyState());
    run.send({ type: "remembered_approvals", action: LIST });
    run.send({ type: "rpc_reply", outcome: list([entry()]) });
    run.send({ type: "remembered_approvals", action: REMOVE });
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_remembered_approvals" });

    run.send({ type: "connection_status", status: { type: "offline" } });

    expect(run.state().pendingIntent).toBeNull();
    expect(run.state().rememberedApprovals).toEqual({ status: "loaded", items: [entry()], path: PATH, error: null });
  });
});

// ---------------------------------------------------------------------------------------
// Refusals: the same one-request-at-a-time rule every ordinary request lives under.
// ---------------------------------------------------------------------------------------

describe("remembered_approvals -- a request that cannot be sent", () => {
  it("is refused, never queued, while another request holds the slot, and the other request is undisturbed", () => {
    const run = stepper(readyState());
    run.send({ type: "compact" });
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_compact" });

    const effects = run.send({ type: "remembered_approvals", action: REMOVE });

    expect(effects).toEqual([]);
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_compact" });
    expect(run.state().rememberedApprovals.error).toBe(REMEMBERED_APPROVALS_BUSY);
    expect(run.state().queuedRememberedList).toBe(false);
  });

  it("is refused while a turn/submit holds the slot", () => {
    const run = stepper(readyState());
    run.send({ type: "submit_turn", text: "hello" });
    expect(run.state().turn).toBe("running");
    for (const action of [LIST, REMOVE]) {
      expect(run.send({ type: "remembered_approvals", action })).toEqual([]);
      expect(run.state().rememberedApprovals.error).toBe(REMEMBERED_APPROVALS_BUSY);
    }
  });

  it("is refused with the not-connected sentence when there is no connection, and nothing is sent or kept", () => {
    const run = stepper(readyState());
    run.send({ type: "connection_status", status: { type: "offline" } });
    for (const action of [LIST, REMOVE]) {
      expect(run.send({ type: "remembered_approvals", action })).toEqual([]);
      expect(run.state().rememberedApprovals.error).toBe(REMEMBERED_APPROVALS_NOT_CONNECTED);
      expect(run.state().pendingIntent).toBeNull();
      expect(run.state().queuedRememberedList).toBe(false);
    }
  });

  it("is refused before the handshake too", () => {
    const run = stepper(initialState());
    expect(run.send({ type: "remembered_approvals", action: LIST })).toEqual([]);
    expect(run.state().rememberedApprovals.error).toBe(REMEMBERED_APPROVALS_NOT_CONNECTED);
  });

  it("says what the key row says about the same two facts: one sentence each, on the one sheet", () => {
    expect(REMEMBERED_APPROVALS_NOT_CONNECTED).toBe(WEB_SEARCH_KEY_NOT_CONNECTED);
    expect(REMEMBERED_APPROVALS_BUSY).toBe(WEB_SEARCH_KEY_BUSY);
  });

  it("rememberedApprovalsBusy is exactly the reducer's own refusal: the buttons are disabled when, and only when, a request would be refused", () => {
    const free = readyState();
    expect(rememberedApprovalsBusy(free)).toBe(false);

    const holding = stepper(readyState());
    holding.send({ type: "remembered_approvals", action: LIST });
    expect(rememberedApprovalsBusy(holding.state())).toBe(true);

    const keyHolding = stepper(readyState());
    keyHolding.send({ type: "websearch_key", action: { action: "status" } });
    expect(rememberedApprovalsBusy(keyHolding.state())).toBe(true);

    const submitting = stepper(readyState());
    submitting.send({ type: "submit_turn", text: "hello" });
    expect(rememberedApprovalsBusy(submitting.state())).toBe(true);

    const offline = stepper(readyState());
    offline.send({ type: "connection_status", status: { type: "offline" } });
    expect(rememberedApprovalsBusy(offline.state())).toBe(true);

    const starting = stepper(initialState());
    starting.send({ type: "connection_status", status: { type: "connected" } });
    starting.send({ type: "connected", connected: connectedFixture() });
    expect(starting.state().entry.kind).toBe("awaiting_models");
    expect(rememberedApprovalsBusy(starting.state())).toBe(true);

    // `remove` is never deferred or dropped, so for it the button's state IS the reducer's decision.
    for (const state of [free, holding.state(), keyHolding.state(), submitting.state(), offline.state(), starting.state()]) {
      const [, effects] = update(state, { type: "remembered_approvals", action: REMOVE });
      expect(effects.length === 0, `busy=${String(rememberedApprovalsBusy(state))}`).toBe(rememberedApprovalsBusy(state));
    }
  });

  it("this section's busy predicate and the MCP group's agree: one slot, one answer to 'can a request go out'", () => {
    const holding = stepper(readyState());
    holding.send({ type: "mcp_servers", action: { action: "list" } });
    const offline = stepper(readyState());
    offline.send({ type: "connection_status", status: { type: "offline" } });
    for (const state of [readyState(), holding.state(), offline.state()]) {
      expect(rememberedApprovalsBusy(state)).toBe(mcpServersBusy(state));
    }
  });
});

// ---------------------------------------------------------------------------------------
// One slot, three questions: the sheet asks the key row's status, the MCP list and this list when
// it opens.
// ---------------------------------------------------------------------------------------

describe("remembered_approvals -- the list the sheet asks for right behind the key row's status and the MCP list", () => {
  it("goes out last, one request at a time: all three answered, no refusal shown", () => {
    const run = stepper(readyState());

    const opening = openSettings(run);

    // Only the key row's request is on the wire; both lists wait, with no notice for any section.
    expect(opening).toEqual([request("websearch/key", { action: "status" })]);
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_websearch_key" });
    expect(run.state().queuedMcpList).toBe(true);
    expect(run.state().queuedRememberedList).toBe(true);
    expect(run.state().webSearchKey.notice).toBeNull();
    expect(run.state().mcpServers.notice).toBeNull();
    expect(run.state().rememberedApprovals.error).toBeNull();

    // The key row's reply is folded, and the same step sends the MCP list -- not this one.
    const afterKey = run.send({ type: "rpc_reply", outcome: keyStatus(true) });
    expect(afterKey).toEqual([request("mcp/servers", { action: "list" })]);
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_mcp_servers" });
    expect(run.state().queuedMcpList).toBe(false);
    expect(run.state().queuedRememberedList).toBe(true);

    // The MCP list's reply is folded, and the same step sends this one.
    const afterMcp = run.send({ type: "rpc_reply", outcome: mcpRoster() });
    expect(afterMcp).toEqual([request("approval/remembered", { action: "list" })]);
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_remembered_approvals" });
    expect(run.state().queuedRememberedList).toBe(false);
    expect(rememberedApprovalsBusy(run.state())).toBe(true);

    // This list's reply frees the slot, and nothing else is left to send.
    const afterList = run.send({ type: "rpc_reply", outcome: list([entry()]) });
    expect(afterList).toEqual([]);
    expect(run.state().rememberedApprovals).toEqual({ status: "loaded", items: [entry()], path: PATH, error: null });
    expect(run.state().pendingIntent).toBeNull();
    expect(rememberedApprovalsBusy(run.state())).toBe(false);
    expect(run.state().mcpServers.servers).toEqual([]);
    expect(run.state().webSearchKey.status).toEqual({ configured: true, source: "file" });
  });

  it("still goes out when the key row's request and the MCP list failed: the sections fail independently", () => {
    const run = stepper(readyState());
    openSettings(run);
    const afterKey = run.send({ type: "rpc_reply", outcome: refusal("the credentials file is unreadable") });
    expect(afterKey).toEqual([request("mcp/servers", { action: "list" })]);
    const afterMcp = run.send({ type: "rpc_reply", outcome: refusal("mcp.json is unreadable") });
    expect(afterMcp).toEqual([request("approval/remembered", { action: "list" })]);
    expect(run.state().webSearchKey.notice).toBe("the credentials file is unreadable");
    expect(run.state().mcpServers.notice).toBe("mcp.json is unreadable");
    run.send({ type: "rpc_reply", outcome: list([]) });
    expect(run.state().rememberedApprovals).toEqual({ status: "loaded", items: [], path: PATH, error: null });
  });

  it("the key row's reply alone releases it when no MCP list is waiting", () => {
    const run = stepper(readyState());
    run.send({ type: "websearch_key", action: { action: "status" } });
    run.send({ type: "remembered_approvals", action: LIST });
    expect(run.state().queuedRememberedList).toBe(true);
    const afterKey = run.send({ type: "rpc_reply", outcome: keyStatus(false) });
    expect(afterKey).toEqual([request("approval/remembered", { action: "list" })]);
    expect(run.state().queuedRememberedList).toBe(false);
  });

  it("waits behind an MCP request that is already in flight: that reply releases it", () => {
    const run = stepper(readyState());
    run.send({ type: "mcp_servers", action: { action: "list" } });
    expect(run.send({ type: "remembered_approvals", action: LIST })).toEqual([]);
    expect(run.state().queuedRememberedList).toBe(true);
    expect(run.state().rememberedApprovals.error).toBeNull();
    const afterMcp = run.send({ type: "rpc_reply", outcome: mcpRoster() });
    expect(afterMcp).toEqual([request("approval/remembered", { action: "list" })]);
  });

  it("does not make a later key reply or MCP reply send a second list", () => {
    const run = stepper(readyState());
    openSettings(run);
    run.send({ type: "rpc_reply", outcome: keyStatus(false) });
    run.send({ type: "rpc_reply", outcome: mcpRoster() });
    run.send({ type: "rpc_reply", outcome: list([]) });
    run.send({ type: "websearch_key", action: { action: "status" } });
    expect(run.send({ type: "rpc_reply", outcome: keyStatus(false) })).toEqual([]);
    run.send({ type: "mcp_servers", action: { action: "list" } });
    expect(run.send({ type: "rpc_reply", outcome: mcpRoster() })).toEqual([]);
    expect(run.state().queuedRememberedList).toBe(false);
  });

  it("a list asked for while one of its own requests is in flight is dropped: that reply is the whole list", () => {
    const run = stepper(readyState());
    run.send({ type: "remembered_approvals", action: REMOVE });
    const effects = run.send({ type: "remembered_approvals", action: LIST });
    expect(effects).toEqual([]);
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_remembered_approvals" });
    expect(run.state().queuedRememberedList).toBe(false);
    expect(run.state().rememberedApprovals.error).toBeNull();
  });

  it("only a list waits: a remove asked for behind the key row's request is refused as busy, and nothing is parked", () => {
    const run = stepper(readyState());
    run.send({ type: "websearch_key", action: { action: "status" } });
    const effects = run.send({ type: "remembered_approvals", action: REMOVE });
    expect(effects).toEqual([]);
    expect(run.state().queuedRememberedList).toBe(false);
    expect(run.state().rememberedApprovals.error).toBe(REMEMBERED_APPROVALS_BUSY);
    // The key row's reply releases nothing.
    expect(run.send({ type: "rpc_reply", outcome: keyStatus(false) })).toEqual([]);
  });

  it("a list asked for behind some OTHER request is refused, not deferred: the wait is for the sheet's own requests only", () => {
    const run = stepper(readyState());
    run.send({ type: "compact" });
    const effects = run.send({ type: "remembered_approvals", action: LIST });
    expect(effects).toEqual([]);
    expect(run.state().queuedRememberedList).toBe(false);
    expect(run.state().rememberedApprovals.error).toBe(REMEMBERED_APPROVALS_BUSY);
  });

  it("with a turn running, all three sections are refused with the busy sentence and nothing waits", () => {
    const run = stepper(readyState());
    run.send({ type: "submit_turn", text: "hello" });
    expect(openSettings(run)).toEqual([]);
    expect(run.state().webSearchKey.notice).toBe(WEB_SEARCH_KEY_BUSY);
    expect(run.state().rememberedApprovals.error).toBe(REMEMBERED_APPROVALS_BUSY);
    expect(run.state().queuedMcpList).toBe(false);
    expect(run.state().queuedRememberedList).toBe(false);
  });

  it("offline, all three sections are refused with the not-connected sentence and nothing waits", () => {
    const run = stepper(readyState());
    run.send({ type: "connection_status", status: { type: "offline" } });
    expect(openSettings(run)).toEqual([]);
    expect(run.state().rememberedApprovals.error).toBe(REMEMBERED_APPROVALS_NOT_CONNECTED);
    expect(run.state().queuedMcpList).toBe(false);
    expect(run.state().queuedRememberedList).toBe(false);
  });

  it("a connection that drops while the lists wait forgets the wait, and the slot is free again", () => {
    const run = stepper(readyState());
    openSettings(run);
    expect(run.state().queuedRememberedList).toBe(true);
    run.send({ type: "connection_status", status: { type: "offline" } });
    expect(run.state().queuedRememberedList).toBe(false);
    expect(run.state().queuedMcpList).toBe(false);
    expect(run.state().pendingIntent).toBeNull();
  });
});
