// T4b (the thinking-level picker): the reducer half. A person picks how hard the model thinks; the
// choice lives in `AppState` per session, and every `turn/submit` the reducer builds carries it --
// as `effort: null` for Default, as the level only while the session's model still lists it, and
// never on a steer. Pure `update()` calls, no wire and no clock, the way `reducer.test.ts` does it.
import { describe, expect, it } from "vitest";

import type { Connected } from "./connection";
import { initialState, thinkingViewFor, update } from "./reducer";
import type { AppEvent, AppState } from "./reducer";
import { effortInForce } from "./thinking";
import type { Event } from "../wire/generated/Event";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";
import type { SessionId } from "../wire/generated/SessionId";
import type { SessionSummary } from "../wire/generated/SessionSummary";

const S1 = "s1" as SessionId;
const S2 = "s2" as SessionId;

function profile(name: string, efforts: readonly string[], defaultEffort: string | null = null): ModelProfileView {
  return { name, model_tag: name, dialect: "openai", base_url: "http://127.0.0.1:1", efforts: [...efforts], default_effort: defaultEffort };
}

/** What the user's own model reports (T4b brief). */
const QWEN = profile("qwen", ["none", "low", "medium", "xhigh"], "medium");
/** A model that reports no levels at all. */
const PLAIN = profile("plain", []);

function summary(id: SessionId, model: string, overrides: Partial<SessionSummary> = {}): SessionSummary {
  return {
    id,
    cwd: "/repo",
    model,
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
    mode: null,
    ...overrides,
  };
}

function connected(served: readonly string[] = ["models", "sessions", "event_stream", "turn_execution"]): Connected {
  return {
    capabilities: { served: [...served] as never, not_yet_served: [] },
    protocolVersion: 29,
    schemaVersion: 1,
    serverVersion: "0.1.0",
    workspace: "/repo",
    buildId: "test-build-id",
  };
}

/** A connected client with session `id` open on `model`, the roster as given. */
function ready(model: string, models: readonly ModelProfileView[] = [QWEN, PLAIN], id: SessionId = S1): AppState {
  return {
    ...initialState(),
    connection: { type: "connected" },
    connected: connected(),
    entry: { kind: "ready", models, summary: summary(id, model) },
  };
}

function apply(state: AppState, ...events: AppEvent[]): AppState {
  let next = state;
  for (const event of events) {
    [next] = update(next, event);
  }
  return next;
}

/** Every `turn/submit` request the effects carry, as its `params`. */
function submitParams(effects: ReturnType<typeof update>[1]): Record<string, unknown>[] {
  const out: Record<string, unknown>[] = [];
  for (const effect of effects) {
    if (effect.type === "send_request" && effect.body.method === "turn/submit") {
      out.push(effect.body.params as unknown as Record<string, unknown>);
    }
  }
  return out;
}

function submitOf(state: AppState, text = "hello"): Record<string, unknown> {
  const [params] = submitParams(update(state, { type: "submit_turn", text })[1]);
  if (params === undefined) {
    throw new Error("no turn/submit was sent");
  }
  return params;
}

describe("effortInForce -- a choice counts only while the model still lists it", () => {
  it("keeps a level the model lists", () => {
    expect(effortInForce("low", ["none", "low"])).toBe("low");
  });

  it("turns a level the model does not list into Default (null)", () => {
    expect(effortInForce("high", ["none", "low"])).toBeNull();
    expect(effortInForce("low", [])).toBeNull();
  });

  it("leaves Default as Default", () => {
    expect(effortInForce(null, ["none", "low"])).toBeNull();
  });
});

describe("turn/submit carries the thinking level", () => {
  it("sends effort null -- never a level -- when nothing was chosen", () => {
    expect(submitOf(ready("qwen"))).toEqual({ session: S1, content: [{ type: "text", text: "hello" }], effort: null });
  });

  it("sends the chosen level", () => {
    const state = apply(ready("qwen"), { type: "set_effort", session: S1, level: "low" });
    expect(submitOf(state).effort).toBe("low");
  });

  it("goes back to effort null when Default is chosen again", () => {
    const state = apply(
      ready("qwen"),
      { type: "set_effort", session: S1, level: "low" },
      { type: "set_effort", session: S1, level: null },
    );
    expect(submitOf(state).effort).toBeNull();
  });

  it("silently falls back to Default when the roster no longer lists the chosen level", () => {
    const chosen = apply(ready("qwen"), { type: "set_effort", session: S1, level: "xhigh" });
    const narrowed: AppState = {
      ...chosen,
      entry: { kind: "ready", models: [profile("qwen", ["none", "low"], "medium"), PLAIN], summary: summary(S1, "qwen") },
    };
    const [after, effects] = update(narrowed, { type: "submit_turn", text: "hello" });
    expect(submitParams(effects)[0]?.effort).toBeNull();
    // Silently: no notice, no warning, nothing the person did not ask for.
    expect(after.chat.items().filter((item) => item.kind === "notice" || item.kind === "warning" || item.kind === "error")).toEqual([]);
  });

  it("sends effort null for a model that lists no levels, whatever was stored for the session", () => {
    const state = apply(ready("plain"), { type: "set_effort", session: S1, level: "low" });
    expect(submitOf(state).effort).toBeNull();
  });

  it("keeps each session's choice to itself, and a new session starts on Default", () => {
    const chosen = apply(ready("qwen"), { type: "set_effort", session: S1, level: "low" });
    const other: AppState = { ...chosen, entry: { kind: "ready", models: [QWEN, PLAIN], summary: summary(S2, "qwen") } };
    expect(submitOf(other).effort).toBeNull();
    const back: AppState = { ...other, entry: { kind: "ready", models: [QWEN, PLAIN], summary: summary(S1, "qwen") } };
    expect(submitOf(back).effort).toBe("low");
  });

  it("is carried by a skill invocation too", () => {
    const state = apply(ready("qwen"), { type: "set_effort", session: S1, level: "none" });
    const [, effects] = update(state, { type: "submit_skill", name: "code-review", arguments: null });
    expect(submitParams(effects)).toEqual([
      { session: S1, content: [], skills: [{ name: "code-review", arguments: null }], effort: "none" },
    ]);
  });

  it("is carried by a line queued behind a running turn, at the level in force when it is sent", () => {
    const running: AppState = { ...apply(ready("qwen"), { type: "set_effort", session: S1, level: "low" }), turn: "running" };
    const [queued] = update(running, { type: "submit_turn", text: "queued line" });
    // Changed while it waits: "applies from your next message", so the drain sends what is in force then.
    const changed = apply(queued, { type: "set_effort", session: S1, level: "xhigh" });
    const [, effects] = update(changed, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "turn_submitted", session: S1, turn: 0 as never } },
    });
    expect(submitParams(effects)).toEqual([{ session: S1, content: [{ type: "text", text: "queued line" }], effort: "xhigh" }]);
  });

  it("is carried by a line queued behind another client's turn when that turn ends", () => {
    const base = apply(ready("qwen"), { type: "set_effort", session: S1, level: "medium" });
    const started: Event = {
      seq: 1 as never,
      session: S1,
      at: 1000 as never,
      body: { journal: { type: "turn_started", turn: 0 as never, trigger: "user" as never } },
    };
    const ended: Event = {
      seq: 2 as never,
      session: S1,
      at: 2000 as never,
      body: { journal: { type: "turn_ended", turn: 0 as never, reason: "completed" } },
    };
    const [running] = update(base, { type: "stream_event", event: started });
    const [queued] = update(running, { type: "submit_turn", text: "queued while bystander" });
    const [, effects] = update(queued, { type: "stream_event", event: ended });
    expect(submitParams(effects)).toEqual([
      { session: S1, content: [{ type: "text", text: "queued while bystander" }], effort: "medium" },
    ]);
  });

  it("is carried by a line typed before the session was ready, sent once it is", () => {
    const early: AppState = {
      ...apply(ready("qwen"), { type: "set_effort", session: S1, level: "low" }),
      entry: { kind: "ready", models: [QWEN, PLAIN], summary: summary(S1, "qwen", { next_seq: 1 as never }) },
    };
    const [queued] = update(early, { type: "submit_turn", text: "early" });
    expect(queued.queuedBeforeReady).toBe("early");
    const preamble: Event = {
      seq: 0 as never,
      session: S1,
      at: 0 as never,
      body: { surface: { type: "preamble", system_prompt: "sys" as never, tools: [] } },
    };
    const [, effects] = update(queued, { type: "stream_event", event: preamble });
    expect(submitParams(effects)).toEqual([{ session: S1, content: [{ type: "text", text: "early" }], effort: "low" }]);
  });

  it("is NOT carried by a steer: it belongs to turn/submit only", () => {
    const steering = connected(["models", "sessions", "event_stream", "turn_execution", "steering", "approvals"]);
    const running: AppState = {
      ...apply(ready("qwen"), { type: "set_effort", session: S1, level: "low" }),
      connected: steering,
      turn: "running",
    };
    const [, effects] = update(running, { type: "submit_turn", text: "actually, do it differently" });
    const steers = effects.flatMap((effect) => (effect.type === "send_control" && effect.body.method === "turn/steer" ? [effect.body.params] : []));
    expect(steers).toHaveLength(1);
    expect(steers[0]).not.toHaveProperty("effort");
    expect(submitParams(effects)).toEqual([]);
  });
});

describe("set_effort and restore_effort", () => {
  it("restore_effort fills in a session nothing was chosen for", () => {
    const state = apply(ready("qwen"), { type: "restore_effort", session: S1, level: "low" });
    expect(submitOf(state).effort).toBe("low");
  });

  it("restore_effort never overrides a choice made in this tab -- Default included", () => {
    const picked = apply(ready("qwen"), { type: "set_effort", session: S1, level: "low" }, { type: "restore_effort", session: S1, level: "xhigh" });
    expect(submitOf(picked).effort).toBe("low");
    const wentBack = apply(ready("qwen"), { type: "set_effort", session: S1, level: null }, { type: "restore_effort", session: S1, level: "xhigh" });
    expect(submitOf(wentBack).effort).toBeNull();
  });

  it("changing the level while a turn runs takes effect and sends nothing", () => {
    const running: AppState = { ...ready("qwen"), turn: "running" };
    const [after, effects] = update(running, { type: "set_effort", session: S1, level: "low" });
    expect(effects).toEqual([]);
    expect(after.turn).toBe("running");
    expect(thinkingViewFor(after)?.chosen).toBe("low");
  });

  it("returns a new state, counted as applied, and leaves the old one alone", () => {
    const before = ready("qwen");
    const [after] = update(before, { type: "set_effort", session: S1, level: "low" });
    expect(after).not.toBe(before);
    expect(after.appliedCount).toBe(before.appliedCount + 1);
    expect(after.effortBySession).not.toBe(before.effortBySession);
    expect(before.effortBySession.has(S1)).toBe(false);
    const [restored] = update(before, { type: "restore_effort", session: S1, level: "low" });
    expect(before.effortBySession.has(S1)).toBe(false);
    expect(restored.effortBySession.get(S1)).toBe("low");
  });
});

describe("thinkingViewFor -- what the picker is shown", () => {
  it("is the roster's levels and default, and the stored choice, for a model that lists levels", () => {
    const state = apply(ready("qwen"), { type: "set_effort", session: S1, level: "low" });
    expect(thinkingViewFor(state)).toEqual({ efforts: ["none", "low", "medium", "xhigh"], defaultEffort: "medium", chosen: "low" });
  });

  it("is null -- no picker -- for a model that lists none", () => {
    expect(thinkingViewFor(ready("plain"))).toBeNull();
  });

  it("is null for a session whose model is not in the roster, and when there is no session", () => {
    expect(thinkingViewFor(ready("retired-profile"))).toBeNull();
    expect(thinkingViewFor(initialState())).toBeNull();
  });

  it("finds the session's model the way the server does: by name, then by model tag, and an empty or 'none' model is the first entry", () => {
    const tagged: ModelProfileView = { ...QWEN, name: "local", model_tag: "qwen3:8b" };
    const roster = [tagged, PLAIN];
    for (const model of ["local", "qwen3:8b", "", "none"]) {
      expect(thinkingViewFor(ready(model, roster))?.efforts, `session model ${JSON.stringify(model)}`).toEqual(QWEN.efforts);
    }
    // The first entry is only the answer for the default request, never for a model the roster
    // does not name: that session has no levels, and is sent none.
    const unknown = ready("not-in-the-roster", roster);
    expect(thinkingViewFor(unknown)).toBeNull();
    expect(submitOf(apply(unknown, { type: "set_effort", session: S1, level: "low" })).effort).toBeNull();
    // And the second entry is found as itself, not as the first.
    expect(thinkingViewFor(ready("plain", roster))).toBeNull();
  });
});

describe("checks on turn submission", () => {
  it("carries user-selected commands with effort without rewriting the draft or attaching them to later steers", () => {
    const state = apply(ready("qwen"), { type: "set_effort", session: S1, level: "low" });
    const checks = ["cargo test", "cargo fmt --check"];
    const [running, effects] = update(state, { type: "submit_turn", text: "Fix it", checks });
    expect(submitParams(effects)).toEqual([{
      session: S1, content: [{ type: "text", text: "Fix it" }], effort: "low", checks,
    }]);
    expect(running.chat.tailIsPendingEcho("Fix it")).toBe(true);
    const [refused, actions] = update(running, { type: "submit_turn", text: "Change criteria", checks: ["true"] });
    expect(actions).toEqual([]);
    expect(refused.queuedSubmit).toBeNull();
    expect(refused.chat.tailIsPendingEcho("Change criteria")).toBe(false);
  });
});
