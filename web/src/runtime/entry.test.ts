import { describe, expect, it } from "vitest";

import type { Connected } from "./connection";
import { advance, entryNoticeFor, initialEntryState, pickResumeTarget, start } from "./entry";
import type { EntryState } from "./entry";
import type { Outcome } from "./slot";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";
import type { Response } from "../wire/generated/Response";
import type { SessionSummary } from "../wire/generated/SessionSummary";
import type { SessionId } from "../wire/generated/SessionId";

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
    buildId: "test-build-id",
    ...overrides,
  };
}

function model(name: string): ModelProfileView {
  return { name, model_tag: `${name}-tag`, dialect: "anthropic", base_url: "http://127.0.0.1:11434", efforts: [], default_effort: null };
}

function session(overrides: Partial<SessionSummary> = {}): SessionSummary {
  return {
    id: sessionId("s1"),
    cwd: "/repo",
    model: "default",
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

function ok(value: Response): Outcome {
  return { ok: true, value };
}

function err(message: string): Outcome {
  return { ok: false, error: { code: -1, message, data: null } };
}

describe("start", () => {
  it("test 7: workspace: null creates nothing and renders its own notice", () => {
    const [state, requests] = start(connected({ workspace: null }));
    expect(state).toEqual({ kind: "no_workspace" });
    expect(requests).toEqual([]);
  });

  it("test 5: Models unserved produces no models/list request at all", () => {
    const [state, requests] = start(connected({ capabilities: { served: [], not_yet_served: ["models"] } }));
    expect(state).toEqual({ kind: "no_provider" });
    expect(requests).toEqual([]);
  });

  it("issues exactly models/list, with no picker state, when a workspace and Models are present", () => {
    const [state, requests] = start(connected());
    expect(state).toEqual({ kind: "awaiting_models" });
    expect(requests).toEqual([{ method: "models/list", params: {} }]);
  });

  it("test 7 (continued): no_workspace and no_provider are distinct sentences", () => {
    const a = entryNoticeFor({ kind: "no_workspace" });
    const b = entryNoticeFor({ kind: "no_provider" });
    expect(a?.sentence).not.toEqual(b?.sentence);
  });
});

describe("advance -- the sequential effect chain", () => {
  it("test 1/3: models -> sessions -> create -> subscribe -> ready, one request at a time, model is roster[0]", () => {
    const c = connected();
    let [state] = start(c);

    let requests;
    [state, requests] = advance(state, c, ok({ type: "models", models: [model("first"), model("second")] }));
    expect(state.kind).toBe("awaiting_sessions");
    expect(requests).toEqual([{ method: "session/list", params: { limit: 50, cwd: null, hidden: "exclude" } }]);

    [state, requests] = advance(state, c, ok({ type: "sessions", sessions: [] }));
    expect(state.kind).toBe("awaiting_create");
    // test 3: the created session's model is roster[0].name -- the first entry is the default.
    expect(requests).toEqual([
      { method: "session/create", params: { cwd: "/repo", model: "first", parent: null, forked_from: null } },
    ]);

    const created = session({ id: sessionId("new") });
    [state, requests] = advance(state, c, ok({ type: "session_created", summary: created }));
    expect(state.kind).toBe("awaiting_subscribe");
    expect(requests).toEqual([{ method: "stream/subscribe", params: { session: sessionId("new"), from_seq: 0 } }]);

    [state, requests] = advance(state, c, ok({ type: "subscribed", session: sessionId("new"), from_seq: 0 as never }));
    expect(state).toEqual({ kind: "ready", models: [model("first"), model("second")], summary: created });
    expect(requests).toEqual([]);
  });

  it("test 2: a non-closed session present substitutes resume for create; a closed session is never the target", () => {
    const c = connected();
    let [state] = start(c);
    [state] = advance(state, c, ok({ type: "models", models: [model("m")] }));

    const closedNewer = session({ id: sessionId("closed"), closed: true, updated_at: 100 as never });
    const openOlder = session({ id: sessionId("open"), closed: false, updated_at: 1 as never });
    const [nextState, requests] = advance(state, c, ok({ type: "sessions", sessions: [closedNewer, openOlder] }));
    expect(nextState.kind).toBe("awaiting_resume");
    expect(requests).toEqual([{ method: "session/resume", params: { session: sessionId("open") } }]);
  });

  it("picks the most recently updated NON-CLOSED session among several", () => {
    const older = session({ id: sessionId("older"), updated_at: 1 as never });
    const closedNewest = session({ id: sessionId("closed"), closed: true, updated_at: 999 as never });
    const newer = session({ id: sessionId("newer"), updated_at: 5 as never });
    expect(pickResumeTarget([older, closedNewest, newer])).toEqual(newer);
  });

  it("test 4: an empty roster creates nothing and renders the no-provider notice", () => {
    const c = connected();
    let [state] = start(c);
    [state] = advance(state, c, ok({ type: "models", models: [] }));
    expect(state).toEqual({ kind: "no_provider" });
    expect(entryNoticeFor(state)?.sentence).toMatch(/no model provider/);
  });

  it("test 6: the cwd sent is byte-identical to the workspace root, never canonicalized or guessed", () => {
    const c = connected({ workspace: "/Weird Path/../not-canonicalized" });
    let [state] = start(c);
    [state] = advance(state, c, ok({ type: "models", models: [model("m")] }));
    const [, requests] = advance(state, c, ok({ type: "sessions", sessions: [] }));
    const body = requests[0];
    expect(body && "params" in body && (body.params as { cwd: string }).cwd).toBe(
      "/Weird Path/../not-canonicalized",
    );
  });

  it("an RPC error at any step becomes the honest `failed` terminal state, naming the server's own message", () => {
    const c = connected();
    const [state] = advance({ kind: "awaiting_models" }, c, err("no provider configured"));
    expect(state).toEqual({ kind: "failed", detail: "no provider configured" });
    expect(entryNoticeFor(state)?.sentence).toContain("no provider configured");
  });

  it("resuming a session surfaces the repaired count for the reducer's own notice, never fabricated", () => {
    const c = connected();
    const resumed = session({ id: sessionId("r") });
    const [state] = advance(
      { kind: "awaiting_resume", models: [model("m")] },
      c,
      ok({
        type: "session_resumed",
        summary: resumed,
        repaired: [{ repair: "turn_interrupted", turn: 0 as never, seq: 0 as never }],
      }),
    );
    expect(state).toEqual({ kind: "awaiting_subscribe", models: [model("m")], summary: resumed, repaired: 1 });
  });
});

describe("entryNoticeFor", () => {
  it("is null while the sequence is still working and once ready -- the transcript renders instead", () => {
    const working: EntryState[] = [
      { kind: "idle" },
      { kind: "awaiting_models" },
      { kind: "awaiting_sessions", models: [] },
      { kind: "awaiting_create", models: [] },
      { kind: "awaiting_resume", models: [] },
      { kind: "awaiting_subscribe", models: [], summary: session(), repaired: 0 },
      { kind: "ready", models: [], summary: session() },
    ];
    for (const state of working) {
      expect(entryNoticeFor(state)).toBeNull();
    }
  });
});

describe("initialEntryState", () => {
  it("is idle", () => {
    expect(initialEntryState()).toEqual({ kind: "idle" });
  });
});
