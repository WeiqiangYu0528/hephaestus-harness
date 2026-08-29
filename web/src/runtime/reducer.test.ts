import { describe, expect, it } from "vitest";

import type { Connected } from "./connection";
import {
  approvalsServed,
  attemptsOf,
  bannerFor,
  echoAttribute,
  initialState,
  noComposerNoticeFor,
  turnExecutionServed,
  turnNoteText,
  update,
} from "./reducer";
import type { AppEvent, AppState } from "./reducer";
import type { ApprovalDecision } from "../wire/generated/ApprovalDecision";
import type { ApprovalId } from "../wire/generated/ApprovalId";
import type { ApprovalPrompt } from "../wire/generated/ApprovalPrompt";
import type { Event } from "../wire/generated/Event";
import type { SessionId } from "../wire/generated/SessionId";
import type { SessionSummary } from "../wire/generated/SessionSummary";
import type { ToolCallId } from "../wire/generated/ToolCallId";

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

/** `v1_with_controls`-shaped: both `Steering` and `Approvals` served, alongside the base set
 * every fixture in this file already assumes. */
function connectedWithControls(): Connected {
  return connected({
    capabilities: {
      served: ["models", "sessions", "event_stream", "turn_execution", "steering", "approvals"],
      not_yet_served: [],
    },
  });
}

function preambleEvent(seq: number): Event {
  return {
    seq: seq as never,
    session: sessionId("s1"),
    at: 0 as never,
    body: { surface: { type: "preamble", system_prompt: "sys" as never, tools: [] } },
  };
}

function approvalPrompt(overrides: Partial<ApprovalPrompt> = {}): ApprovalPrompt {
  return {
    call: "toolu_9" as ToolCallId,
    name: "bash",
    args: { command: "date" },
    summary: "command does not parse as bash: date",
    policy: "tool-policy",
    ...overrides,
  };
}

function approvalDecidedEvent(call: string, decision: ApprovalDecision, seq = 10): Event {
  return {
    seq: seq as never,
    session: sessionId("s1"),
    at: 0 as never,
    body: { journal: { type: "approval_decided", call: call as ToolCallId, decision } },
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

  // T14 REPLACES the old T10 refusal with real queue semantics (coordinator addendum item 3):
  // a submit while the slot is occupied is QUEUED VISIBLY, not refused -- see the
  // "App::submit_line's three-way branch" describe block below for the full port.
  it("submit_turn while a turn is already running (Steering unserved) queues visibly and echoes once", () => {
    const running = { ...readyState(), turn: "running" as const };
    const [state, effects] = update(running, { type: "submit_turn", text: "second" });
    expect(effects).toEqual([]);
    expect(state.queuedSubmit).toBe("second");
    expect(state.chat.items()).toEqual([{ kind: "user", text: "second", echo: "pending", images: [] }]);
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

describe("approvalsServed", () => {
  it("is false with no handshake, false when not_yet_served, true when served", () => {
    expect(approvalsServed(null)).toBe(false);
    expect(approvalsServed(connected())).toBe(false); // the base fixture never advertises it.
    expect(approvalsServed(connectedWithControls())).toBe(true);
  });
});

// Task 13: approvals -- the composer takeover. Global Constraint 2 is this task's spine.
describe("approval_request / approval_resolved_notification (Global Constraint 2, both directions)", () => {
  // Test (5): an approval/request under v1_without_loop capabilities produces a banner, no
  // takeover, and no keystroke is harvested -- `app.rs:970-976`'s inbound gate, ported.
  it("an unadvertised approval/request is refused with a banner and never queued", () => {
    const running = { ...readyState(), turn: "running" as const }; // the slot IS occupied -- the
    // gate must refuse regardless, since the whole point is a server that never advertised
    // Approvals has no business opening a modal at all, occupied slot or not.
    const [state, effects] = update(running, {
      type: "approval_request",
      approval: 0 as ApprovalId,
      session: sessionId("s1"),
      request: approvalPrompt(),
    });
    expect(effects).toEqual([]);
    expect(state.approvals).toEqual([]);
    const said = state.chat.items().map((i) => (i.kind === "warning" ? i.text : "")).join(" ");
    expect(said).toContain("Approvals");
    expect(said).toContain("without advertising");

    // THE EXHAUSTIVE SWEEP (Global Constraint 2's own wording: "no key on EITHER send path
    // produces an approval effect"): with the queue empty (the refusal above never queued it),
    // every one of the five `ApprovalDecision` values is a no-op -- `answerFront` on an empty
    // queue returns `null`, so NOTHING reaches the wire regardless of which decision a bugged or
    // hostile caller tried to dispatch.
    const decisions: ApprovalDecision[] = ["allow_once", "allow_always", "deny", "cancelled", "timed_out"];
    for (const decision of decisions) {
      const [, decideEffects] = update(state, { type: "approval_decide", decision });
      expect(decideEffects, `decision ${decision} must produce no effect against an empty queue`).toEqual([]);
    }
  });

  it("queues at the tail when Approvals IS served -- a second request queues behind the first", () => {
    const ready = { ...readyState(), connected: connectedWithControls() };
    const [afterFirst] = update(ready, {
      type: "approval_request",
      approval: 0 as ApprovalId,
      session: sessionId("s1"),
      request: approvalPrompt({ call: "toolu_9" as ToolCallId }),
    });
    expect(afterFirst.approvals).toHaveLength(1);

    // Test (8): a second request queues behind the first.
    const [afterSecond] = update(afterFirst, {
      type: "approval_request",
      approval: 1 as ApprovalId,
      session: sessionId("s1"),
      request: approvalPrompt({ call: "toolu_10" as ToolCallId, name: "write", args: { path: "/etc/hosts" } }),
    });
    expect(afterSecond.approvals).toHaveLength(2);
    expect(afterSecond.approvals[0]?.approval).toBe(0);
    expect(afterSecond.approvals[1]?.approval).toBe(1);

    // ...and opens (becomes index 0) once the first is answered.
    const [afterAnswer, decideEffects] = update(afterSecond, { type: "approval_decide", decision: "allow_once" });
    expect(afterAnswer.approvals).toHaveLength(1);
    expect(afterAnswer.approvals[0]?.approval).toBe(1);
    expect(decideEffects).toEqual([
      { type: "send_control", body: { method: "approval/respond", params: { approval: 0, decision: "allow_once" } } },
    ]);
  });

  // Test (6): an approval/resolved under the same (unserved) capabilities changes NO dialog
  // state -- the same gate, mirrored exactly, protocol-amendments-gui.md §5.3.
  it("an unadvertised approval/resolved is refused and dismisses nothing", () => {
    // A queue seeded directly (bypassing the request-side gate, which is pinned separately
    // above) so this test isolates the RESOLVED-side gate on its own, exactly like the Rust
    // pair's own stated reasoning.
    const seeded: AppState = {
      ...readyState(),
      approvals: [{ approval: 0 as ApprovalId, session: sessionId("s1"), prompt: approvalPrompt() }],
    };
    const [state, effects] = update(seeded, {
      type: "approval_resolved_notification",
      approval: 0 as ApprovalId,
      session: sessionId("s1"),
    });
    expect(effects).toEqual([]);
    expect(state.approvals).toEqual(seeded.approvals); // STILL open -- no dialog state changed.
    const said = state.chat.items().map((i) => (i.kind === "warning" ? i.text : "")).join(" ");
    expect(said).toContain("Approvals");
  });

  it("a served approval/resolved dismisses exactly the matching id, others stay queued", () => {
    const seeded: AppState = {
      ...readyState(),
      connected: connectedWithControls(),
      approvals: [
        { approval: 0 as ApprovalId, session: sessionId("s1"), prompt: approvalPrompt({ call: "toolu_9" as ToolCallId }) },
        { approval: 1 as ApprovalId, session: sessionId("s1"), prompt: approvalPrompt({ call: "toolu_10" as ToolCallId }) },
      ],
    };
    const [state] = update(seeded, {
      type: "approval_resolved_notification",
      approval: 0 as ApprovalId,
      session: sessionId("s1"),
    });
    expect(state.approvals).toEqual([seeded.approvals[1]]);
  });
});

// Test (4): each of a/A/d sends the matching ApprovalDecision on the CONTROL path while
// turn/submit still occupies the slot -- `every_key_answers_on_the_control_path_without_
// touching_the_slot`, ported. `decisionForKey`'s own mapping (a/A/d/Escape) is pinned in
// `approvals.test.ts`; this is the reducer half -- the SEND, not the keymap.
describe("approval_decide (the control path, off the slot)", () => {
  it.each([
    ["allow_once", "allow_once"],
    ["allow_always", "allow_always"],
    ["deny", "deny"],
  ] as const)("decision %s sends ApprovalResponse on send_control while turn/submit occupies the slot", (_label, decision) => {
    const running: AppState = {
      ...readyState(),
      connected: connectedWithControls(),
      turn: "running",
      approvals: [{ approval: 7 as ApprovalId, session: sessionId("s1"), prompt: approvalPrompt() }],
    };
    const [state, effects] = update(running, { type: "approval_decide", decision });
    expect(effects).toEqual([
      { type: "send_control", body: { method: "approval/respond", params: { approval: 7, decision } } },
    ]);
    expect(state.turn).toBe("running"); // the slot is UNTOUCHED by the control reply.
    expect(state.approvals).toEqual([]);
  });
});

// Test (7): an ApprovalDecided journal event for the OPEN call closes the takeover with the
// "decided elsewhere" notice (spec §7.5's case (b)).
describe("stream_event carrying an ApprovalDecided journal event (spec §7.5's case (b))", () => {
  it("closes the open takeover and renders a decided-elsewhere notice naming the decision", () => {
    const seeded: AppState = {
      ...readyState(),
      approvals: [{ approval: 0 as ApprovalId, session: sessionId("s1"), prompt: approvalPrompt({ call: "toolu_9" as ToolCallId }) }],
    };
    const [state] = update(seeded, { type: "stream_event", event: approvalDecidedEvent("toolu_9", "timed_out") });
    expect(state.approvals).toEqual([]);
    const said = state.chat.items().map((i) => (i.kind === "notice" ? i.text : "")).join(" ");
    expect(said).toContain("decided elsewhere");
    expect(said).toContain("timed out");
  });

  it("a decision for a QUEUED (not open) call is silently removed -- no notice", () => {
    const seeded: AppState = {
      ...readyState(),
      approvals: [
        { approval: 0 as ApprovalId, session: sessionId("s1"), prompt: approvalPrompt({ call: "toolu_9" as ToolCallId }) },
        { approval: 1 as ApprovalId, session: sessionId("s1"), prompt: approvalPrompt({ call: "toolu_10" as ToolCallId }) },
      ],
    };
    const [state] = update(seeded, { type: "stream_event", event: approvalDecidedEvent("toolu_10", "cancelled") });
    expect(state.approvals).toEqual([seeded.approvals[0]]);
    expect(state.chat.items().some((i) => i.kind === "notice")).toBe(false);
  });
});

// Task 13's "two clients, one approval": the `ApprovalRecorded` control reply names the decision
// this client itself sent (`answered_approvals`'s own bookkeeping, `app.rs:1023-1028`).
describe("control_reply for approval/respond", () => {
  it("names the decision in a chat notice once ApprovalRecorded answers it", () => {
    const running: AppState = {
      ...readyState(),
      connected: connectedWithControls(),
      turn: "running",
      approvals: [{ approval: 3 as ApprovalId, session: sessionId("s1"), prompt: approvalPrompt() }],
    };
    const [afterDecide] = update(running, { type: "approval_decide", decision: "allow_always" });
    expect(afterDecide.answeredApprovals).toEqual([[3, "allow_always"]]);

    const [state, effects] = update(afterDecide, {
      type: "control_reply",
      method: "approval/respond",
      outcome: { ok: true, value: { type: "approval_recorded", approval: 3 as ApprovalId } },
    });
    expect(effects).toEqual([]);
    expect(state.answeredApprovals).toEqual([]);
    const said = state.chat.items().map((i) => (i.kind === "notice" ? i.text : "")).join(" ");
    expect(said).toContain("allowed always");
  });
});

// Task 14: interrupt, steer, and the visible queue.
describe("App::submit_line's three-way branch, ported (Task 14)", () => {
  // Test (2): Enter mid-turn with Steering served sends turn/steer on the control path, off the
  // slot.
  it("mid-turn with Steering served sends turn/steer on the control path and echoes once", () => {
    const running: AppState = { ...readyState(), connected: connectedWithControls(), turn: "running" };
    const [state, effects] = update(running, { type: "submit_turn", text: "steer me" });
    expect(effects).toEqual([
      {
        type: "send_control",
        body: {
          method: "turn/steer",
          params: { session: sessionId("s1"), channel: "steer", drain: "one_at_a_time", content: [{ type: "text", text: "steer me" }] },
        },
      },
    ]);
    expect(state.turn).toBe("running"); // the slot is untouched.
    expect(state.steersInFlight).toEqual(["steer me"]);
    expect(state.chat.items()).toEqual([{ kind: "user", text: "steer me", echo: "pending", images: [] }]);
  });

  // Test (3): the same with Steering unserved queues visibly and sends nothing --
  // `enter_while_running_still_queues_against_a_server_that_does_not_steer`, ported.
  it("mid-turn with Steering unserved queues visibly and sends nothing", () => {
    const running: AppState = { ...readyState(), turn: "running" }; // base fixture: no `steering`.
    const [state, effects] = update(running, { type: "submit_turn", text: "queued line" });
    expect(effects).toEqual([]);
    expect(state.queuedSubmit).toBe("queued line");
    expect(state.chat.items()).toEqual([{ kind: "user", text: "queued line", echo: "pending", images: [] }]);
  });

  // Test (4): a second queued submit is refused with a notice and appends NO second echo --
  // `queued_submit_echoes_once_and_refused_submit_echoes_nothing`, ported.
  it("a second queued submit is refused with a notice and echoes nothing", () => {
    const running: AppState = { ...readyState(), turn: "running" };
    const [afterFirst] = update(running, { type: "submit_turn", text: "first" });
    const [afterSecond, effects] = update(afterFirst, { type: "submit_turn", text: "second" });
    expect(effects).toEqual([]);
    expect(afterSecond.queuedSubmit).toBe("first"); // unchanged -- the second never overwrites it.
    const userItems = afterSecond.chat.items().filter((i) => i.kind === "user");
    expect(userItems).toHaveLength(1); // exactly one echo, ever.
    expect(afterSecond.chat.items().some((i) => i.kind === "notice")).toBe(true);
  });

  // `submit_while_in_flight_queues_and_dispatches_when_the_slot_frees`, ported: the drain fires
  // exactly once the in-flight turn's own reply lands, dispatching turn/submit directly (never
  // re-entering this branch, so the already-echoed queued line is never echoed twice).
  it("the queued line dispatches when the slot frees, without a second echo", () => {
    const running: AppState = { ...readyState(), turn: "running" };
    const [queued] = update(running, { type: "submit_turn", text: "queued line" });
    expect(queued.chat.items()).toHaveLength(1);

    const [drained, effects] = update(queued, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "turn_submitted", session: sessionId("s1"), turn: 0 as never, reason: "completed" as never } },
    });
    expect(drained.queuedSubmit).toBeNull();
    expect(drained.turn).toBe("running"); // the drained line occupies the slot again.
    expect(effects).toEqual([
      {
        type: "send_request",
        body: { method: "turn/submit", params: { session: sessionId("s1"), content: [{ type: "text", text: "queued line" }] } },
      },
    ]);
    // Still exactly one echo for "queued line" -- the drain never re-echoes it.
    const echoesOfQueuedLine = drained.chat.items().filter((i) => i.kind === "user" && i.text === "queued line");
    expect(echoesOfQueuedLine).toHaveLength(1);
  });
});

// Test (5): Esc's three-way decision -- `interrupt_turn`'s own served/unserved branch, and the
// idle no-op it never reaches (that half is `ui/Composer.tsx`'s own local `setText("")`,
// pinned in `steering.test.ts`'s `escapeIntent` coverage instead, since it touches no reducer
// state at all).
describe("interrupt_turn (App::interrupt_turn, app.rs:1001-1021, ported)", () => {
  it("running and Steering served: sends turn/interrupt on the control path and notices 'interrupting…'", () => {
    const running: AppState = { ...readyState(), connected: connectedWithControls(), turn: "running" };
    const [state, effects] = update(running, { type: "interrupt_turn" });
    expect(effects).toEqual([
      { type: "send_control", body: { method: "turn/interrupt", params: { session: sessionId("s1") } } },
    ]);
    expect(state.turn).toBe("running"); // untouched -- the interrupt is a CONTROL frame.
    expect(state.chat.items().some((i) => i.kind === "notice" && i.text.includes("interrupting"))).toBe(true);
  });

  it("running and Steering unserved: sends nothing and says so honestly", () => {
    const running: AppState = { ...readyState(), turn: "running" }; // base fixture: no `steering`.
    const [state, effects] = update(running, { type: "interrupt_turn" });
    expect(effects).toEqual([]);
    const said = state.chat.items().map((i) => (i.kind === "notice" ? i.text : "")).join(" ");
    expect(said).toContain("does not serve steering");
  });

  it("idle: a quiet no-op even with Steering served -- esc_while_idle_sends_nothing_even_with_steering_served", () => {
    const idle: AppState = { ...readyState(), connected: connectedWithControls(), turn: "idle" };
    const itemsBefore = idle.chat.length();
    const [state, effects] = update(idle, { type: "interrupt_turn" });
    expect(effects).toEqual([]);
    expect(state.chat.length()).toBe(itemsBefore);
  });

  it("the ack renders a distinct 'next step boundary' notice once the control reply lands", () => {
    const running: AppState = { ...readyState(), connected: connectedWithControls(), turn: "running" };
    const [afterSend] = update(running, { type: "interrupt_turn" });
    const [state, effects] = update(afterSend, {
      type: "control_reply",
      method: "turn/interrupt",
      outcome: { ok: true, value: { type: "interrupted", session: sessionId("s1") } },
    });
    expect(effects).toEqual([]);
    expect(state.chat.items().some((i) => i.kind === "notice" && i.text.includes("next step boundary"))).toBe(true);
  });
});

// Test (6): a refused turn/steer (-32009 SteerRejected) fails the pending echo MATCHING that
// text, never the oldest -- `steer_rejected_renders_both_drain_modes_and_fails_the_echo`, ported.
describe("control_reply for turn/steer (a refused steer fails the MATCHING echo)", () => {
  it("fails the echo matching the steered text, not the running turn's own older submit", () => {
    // The running turn's own submit occupies the slot (its own pending echo is older); a steer
    // is sent alongside it while it runs.
    const running: AppState = { ...readyState(), connected: connectedWithControls(), turn: "running" };
    running.chat.pushPendingEcho("the original turn"); // older -- must NOT be the one that fails.
    const [afterSteer] = update(running, { type: "submit_turn", text: "steer me" });
    expect(afterSteer.steersInFlight).toEqual(["steer me"]);

    const [state, effects] = update(afterSteer, {
      type: "control_reply",
      method: "turn/steer",
      outcome: {
        ok: false,
        error: {
          code: -32009,
          message: "steer drain mode mismatch",
          data: { kind: "steer_rejected", session: sessionId("s1"), requested: "one_at_a_time", configured: "all" },
        },
      },
    });
    expect(effects).toEqual([]);
    expect(state.steersInFlight).toEqual([]);

    const originalItem = state.chat.items().find((i) => i.kind === "user" && i.text === "the original turn");
    const steerItem = state.chat.items().find((i) => i.kind === "user" && i.text === "steer me");
    expect(originalItem?.kind === "user" && originalItem.echo).toBe("pending"); // untouched.
    expect(steerItem?.kind === "user" && steerItem.echo).toBe("failed");

    // "renders both drain modes": the rendered error names BOTH the requested and configured
    // DrainMode, not just the bare message.
    const errorText = state.chat
      .items()
      .filter((i) => i.kind === "error")
      .map((i) => (i.kind === "error" ? i.error.message : ""))
      .join(" ");
    expect(errorText).toContain("one_at_a_time");
    expect(errorText).toContain("all");
  });
});

// Test (7): TurnEndReason::Aborted renders "you stopped it" and Interrupted renders "the harness
// stopped between steps" -- the two must not share wording (spec §8.3).
describe("turnNoteText (spec §8.3: Aborted and Interrupted must not share wording)", () => {
  it("gives Aborted and Interrupted distinct sentences", () => {
    const aborted = turnNoteText("aborted");
    const interrupted = turnNoteText("interrupted");
    expect(aborted).not.toBe(interrupted);
    expect(aborted).toContain("you stopped it");
    expect(interrupted).toContain("harness stopped between steps");
  });

  it("covers every TurnEndReason with a distinct sentence", () => {
    const reasons: Array<Parameters<typeof turnNoteText>[0]> = ["completed", "aborted", "interrupted", "error", "max_steps"];
    const sentences = reasons.map(turnNoteText);
    expect(new Set(sentences).size).toBe(reasons.length);
  });
});
