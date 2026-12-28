import { describe, expect, it } from "vitest";

import type { Connected } from "./connection";
import { entryNoticeFor } from "./entry";
import {
  approvalsServed,
  attemptsOf,
  bannerFor,
  blobsServed,
  canStopButton,
  compactionOutcomeSentence,
  echoAttribute,
  initialState,
  isNoProvider,
  MAX_BLOB_BYTES_CLIENT,
  MAX_PENDING_ATTACHMENTS,
  noComposerNoticeFor,
  questionsForActiveSession,
  sessionStatus,
  sessionStatusFor,
  turnExecutionServed,
  turnIsRunning,
  turnIsRunningFor,
  turnNoteText,
  update,
} from "./reducer";
import type { AppEvent, AppState, PendingAttachment, SessionStatus } from "./reducer";
import { LOG_EXPORT_PAGE_SIZE } from "../constants";
import type { ChatImage } from "../projection/chat";
import type { ApprovalDecision } from "../wire/generated/ApprovalDecision";
import type { ApprovalId } from "../wire/generated/ApprovalId";
import type { ApprovalPrompt } from "../wire/generated/ApprovalPrompt";
import type { BlobHash } from "../wire/generated/BlobHash";
import type { CompactionOutcome } from "../wire/generated/CompactionOutcome";
import type { ContentBlock } from "../wire/generated/ContentBlock";
import type { Event } from "../wire/generated/Event";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";
import type { PermissionMode } from "../wire/generated/PermissionMode";
import type { QuestionAnswer } from "../wire/generated/QuestionAnswer";
import type { QuestionId } from "../wire/generated/QuestionId";
import type { QuestionPrompt } from "../wire/generated/QuestionPrompt";
import type { RpcError } from "../wire/generated/RpcError";
import type { ScannedRootView } from "../wire/generated/ScannedRootView";
import type { SessionId } from "../wire/generated/SessionId";
import type { SessionSummary } from "../wire/generated/SessionSummary";
import type { SkillSkippedView } from "../wire/generated/SkillSkippedView";
import type { SkillView } from "../wire/generated/SkillView";
import type { TodoItem } from "../wire/generated/TodoItem";
import type { ToolCallId } from "../wire/generated/ToolCallId";
import type { TurnEndReason } from "../wire/generated/TurnEndReason";
import type { UserOrigin } from "../wire/generated/UserOrigin";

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

function questionPrompt(overrides: Partial<QuestionPrompt> = {}): QuestionPrompt {
  return {
    question: "Which database?",
    header: "Database",
    options: [
      { label: "SQLite", description: "one file" },
      { label: "Postgres", description: null },
      { label: "DuckDB", description: null },
    ],
    multiple: false,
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
    context_window: null,
    // ui-mac-native-plan.md T1: `SessionSummary.title`, `null` the same "not measured by this
    // fixture" default -- a fresh session has no human prompt to derive one from yet.
    title: null,
    // permission-modes-plan.md Task 5/8 (permission-modes.md §5.2, Ruling P7): `null` is the
    // honest default here too, the same "not measured by this fixture" shape `context_window`'s
    // own default already uses.
    mode: null,
  };
  return {
    ...initialState(),
    // Task 16's own fix for the gap `runtime/reducer.ts`'s `submit_turn` doc used to name
    // explicitly: before Task 16, `state.connection.type` was never checked at all, so this
    // fixture's own default (`"connecting"`, from `initialState()`) never mattered. It matters
    // now -- a disconnected `readyState()` would make EVERY existing submit/interrupt test in
    // this file fail its own disconnected guard, which is not what any of them are testing.
    connection: { type: "connected" },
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
    // `seq: 3` is the seq rail's coordinate (U3, `projection/chat.ts`'s `ChatItem.seq`): a row
    // projected from an event carries that event's own seq -- here the `preambleEvent(3)` this
    // case already names. Every OTHER chat assertion in this file is about a client-authored
    // item (a pending echo, a notice, an error), which honestly carries no coordinate at all.
    expect(state.chat.items()).toEqual([{ kind: "session_start", tools: 0, seq: 3 }]);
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

  it("Task 16: a reconnect while the entry sequence was mid-flight (never reached ready) restarts it clean", () => {
    // Resolved (Task 16's own concern, named in this test's old title): a `connected` event
    // arriving while `entry.kind` is progressed-but-not-`ready` is a RECONNECT whose original
    // in-flight request died with the old connection (`applyTransportLoss` never touches
    // `entry` -- there is nothing yet to reattach TO). Leaving it as an inert no-op, as this
    // test used to pin, would strand the tab in `awaiting_models` forever with no event able to
    // advance it: nothing schedules a retry of an entry-sequence request. Restarting from
    // `start()` -- exactly like a first connect -- is the honest recovery.
    const progressed = { ...initialState(), entry: { kind: "awaiting_models" as const } };
    const [state, effects] = update(progressed, { type: "connected", connected: connected() });
    expect(state.entry).toEqual({ kind: "awaiting_models" });
    expect(effects).toEqual([{ type: "send_request", body: { method: "models/list", params: {} } }]);
    expect(state.pendingIntent).toBeNull();
  });

  it("binds a team turn to the acknowledged mode and ignores stale preference replies", () => {
    const [reading, effects] = update(readyState(), { type: "team_mode", mode: null });
    expect(effects).toEqual([{ type: "send_control", body: { method: "team/mode", params: { mode: null } } }]);
    const lookup = reading.teamModePending;
    if (!lookup) throw new Error("missing team preference request");
    const limits = { max_calls: 48, slots: 1, max_seconds: null, max_tokens: null };
    const reply = { type: "control_reply", lookup, method: "team/mode",
      outcome: { ok: true, value: { type: "team_mode", mode: "hybrid", limits } },
    } as const;
    const [ready] = update(reading, reply);
    expect(ready.teamMode).toBe("hybrid");
    const [saving] = update(ready, { type: "team_mode", mode: "swarm" });
    const save = saving.teamModePending;
    if (!save) throw new Error("missing team preference update");
    expect(update(saving, reply)[0].teamModePending).toBe(save);
    const [saved] = update(saving, { ...reply, lookup: save, outcome: { ok: true, value: { type: "team_mode", mode: "swarm", limits } } });
    const [running, commands] = update(saved, { type: "submit_turn", text: "Two views", team: "swarm" });
    expect(commands).toEqual([{ type: "send_request", body: {
      method: "team/submit", params: { session: sessionId("s1"), mode: "swarm", goal: "Two views", effort: null },
    } }]);
    expect(running.awaitingTurnStart).toBe(sessionId("s1"));
    expect(running.chat.tailIsPendingEcho("Two views")).toBe(true);
  });

  it("never turns a blocked team run into a steer, queued solo chat or shell check", () => {
    const team = { type: "submit_turn", text: "Discuss", team: "hybrid" } as const;
    for (const state of [
      initialState(),
      { ...readyState(), teamMode: "swarm" as const },
      { ...readyState(), teamMode: "hybrid" as const, turn: "running" as const },
    ]) {
      const [after, effects] = update(state, team);
      expect(effects).toEqual([]);
      expect(after.queuedBeforeReady).toBeNull();
      expect(after.queuedSubmit).toBeNull();
      expect(after.chat.tailIsPendingEcho(team.text)).toBe(false);
    }
    const [blocked, effects] = update({ ...readyState(), teamMode: "hybrid" }, { ...team, checks: ["cargo test"] });
    expect(effects).toEqual([]);
    expect(blocked.chat.tailIsPendingEcho(team.text)).toBe(false);
  });

  it("submit_turn while ready pushes a pending echo immediately and sends turn/submit", () => {
    const [state, effects] = update(readyState(), { type: "submit_turn", text: "hello" });
    expect(state.chat.items()).toEqual([{ kind: "user", text: "hello", echo: "pending", images: [] }]);
    expect(state.turn).toBe("running");
    expect(effects).toEqual([
      {
        type: "send_request",
        body: { method: "turn/submit", params: { session: sessionId("s1"), content: [{ type: "text", text: "hello" }], effort: null } },
      },
    ]);
  });

  // Maintainer ruling (2026-08-30): the composer is ALWAYS visible from cold load, including
  // the three terminal entry states that used to render `EmptyState` INSTEAD of it
  // (`ui/App.tsx`). Submitting in one of those states can reach no session at all, so it
  // dispatches nothing on the wire -- but it must not go on being a silent no-op either
  // (that was the old, now-superseded behavior for `entry.kind !== "ready"`): an honest item
  // lands in the transcript, reusing `runtime/entry.ts`'s OWN sentence for the state verbatim
  // (Constraint 10: never a second, freshly-invented wording for the same missing fact), and
  // the composer's draft survives (`state.chat.tailIsPendingEcho` sees no pending echo here,
  // which is `ui/Composer.tsx`'s own signal to keep the typed text -- no new plumbing needed).
  describe("submit_turn in a terminal entry state (maintainer ruling 2026-08-30): zero wire effects, one honest chat item reusing entry.ts's own sentence, nothing echoed", () => {
    it("no_provider", () => {
      const state: AppState = { ...readyState(), entry: { kind: "no_provider" } };
      const [after, effects] = update(state, { type: "submit_turn", text: "hello" });
      expect(effects).toEqual([]);
      expect(after.chat.tailIsPendingEcho("hello")).toBe(false);
      expect(after.chat.items()).toEqual([
        { kind: "notice", text: entryNoticeFor({ kind: "no_provider" })?.sentence },
      ]);
    });

    it("no_workspace -- its own distinct sentence, never sharing wording with no_provider's", () => {
      const state: AppState = { ...readyState(), entry: { kind: "no_workspace" } };
      const [after, effects] = update(state, { type: "submit_turn", text: "hello" });
      expect(effects).toEqual([]);
      expect(after.chat.tailIsPendingEcho("hello")).toBe(false);
      const expectedSentence = entryNoticeFor({ kind: "no_workspace" })?.sentence;
      expect(after.chat.items()).toEqual([{ kind: "notice", text: expectedSentence }]);
      expect(expectedSentence).not.toEqual(entryNoticeFor({ kind: "no_provider" })?.sentence);
    });

    it("failed -- names the same detail entryNoticeFor renders", () => {
      const state: AppState = { ...readyState(), entry: { kind: "failed", detail: "boom" } };
      const [after, effects] = update(state, { type: "submit_turn", text: "hello" });
      expect(effects).toEqual([]);
      expect(after.chat.items()).toEqual([
        { kind: "notice", text: entryNoticeFor({ kind: "failed", detail: "boom" })?.sentence },
      ]);
    });

    // UI fix-up (2026-09-03, item 2): superseded -- a non-terminal in-flight entry state used
    // to be a silent no-op that dropped the keystroke forever (the failing `screenshots.spec.ts`
    // case this batch fixes: the composer accepted "keep working forever" the instant
    // `data-conn` read "connected", well before `data-session-status` left "none", and the
    // message simply vanished). It now defers the ONE draft into `queuedBeforeReady` instead --
    // no wire effect yet, no echo yet (there is no session to hang one off), but nothing is
    // lost. See the "a submit that arrives before the session is ready" describe block below
    // for the full deferred-then-flushed round trip, shared with item 1.
    it("a non-terminal in-flight entry state (e.g. awaiting_models) queues the draft rather than dropping it", () => {
      const state: AppState = { ...readyState(), entry: { kind: "awaiting_models" } };
      const [after, effects] = update(state, { type: "submit_turn", text: "hello" });
      expect(effects).toEqual([]);
      expect(after.chat.items()).toEqual([]);
      expect(after.queuedBeforeReady).toBe("hello");
    });

    it("a second submit while one is already queued before-ready is refused with a visible notice, not silently dropped or double-queued", () => {
      const state: AppState = { ...readyState(), entry: { kind: "awaiting_models" }, queuedBeforeReady: "first" };
      const [after, effects] = update(state, { type: "submit_turn", text: "second" });
      expect(effects).toEqual([]);
      expect(after.queuedBeforeReady).toBe("first"); // unchanged -- the second never overwrites it.
      expect(after.chat.items()).toEqual([
        { kind: "notice", text: "a line is already queued — the session is still starting" },
      ]);
    });
  });

  // UI fix-up (2026-09-03, items 1+2, one root cause): a `submit_turn` that arrives before this
  // client's own subscription has finished delivering the backlog that existed when the session
  // became known -- most concretely, before the session's own opening `Preamble` (the
  // transcript's `session_start` row) has landed -- must neither be dropped (item 2) nor push a
  // local echo that lands AHEAD of that row (item 1, the ordering defect in
  // `test-results/design/02-tool-card.png`: the local echo used to be pushed straight onto the
  // chat log's tail regardless of what had or had not arrived yet). Both share the exact same
  // fix: defer into `queuedBeforeReady`, with no echo, until `sessionCaughtUpToReady` reads
  // `true`, then flush -- exercised here end to end, entry transition through to the
  // `stream_event` that finally makes it safe.
  describe("a submit that arrives before the session is ready (item 1's ordering fix, item 2's drop fix)", () => {
    it("submit_turn while entry is ready but this client has not yet caught up to the session's own backlog defers, with no echo", () => {
      // `next_seq: 1` (unlike `readyState()`'s own `next_seq: 0` fixture): one event -- the
      // session's own `Preamble` -- already exists server-side, but `seqHigh` is still `null`,
      // so this client has not seen it yet.
      const notCaughtUp: AppState = {
        ...readyState(),
        entry: { kind: "ready", models: [], summary: summary({ next_seq: 1 as never }) },
      };
      const [after, effects] = update(notCaughtUp, { type: "submit_turn", text: "run the command" });
      expect(effects).toEqual([]);
      expect(after.queuedBeforeReady).toBe("run the command");
      // THE PIN: no pending echo lands on the tail -- that is exactly how it would have jumped
      // ahead of `session_start` once the Preamble event finally arrived.
      expect(after.chat.items()).toEqual([]);
      expect(after.turn).toBe("idle");
    });

    it("session_start precedes the first user message after a submit + confirmation -- the deferred draft flushes once its own Preamble event lands, never before", () => {
      const notCaughtUp: AppState = {
        ...readyState(),
        entry: { kind: "ready", models: [], summary: summary({ next_seq: 1 as never }) },
      };
      const [queued] = update(notCaughtUp, { type: "submit_turn", text: "run the command" });
      expect(queued.chat.items()).toEqual([]); // still nothing on screen -- see the test above.

      // The Preamble event this client was actually waiting for now arrives.
      const [flushed, effects] = update(queued, { type: "stream_event", event: preambleEvent(0) });

      // THE PIN (this task's own headline assertion): `session_start` -- projected from the
      // Preamble that just arrived -- is item 0; the deferred draft's own pending echo -- pushed
      // by THIS SAME reducer call, only after `chat.pushEvent` folded the Preamble in -- is item
      // 1. Never the other order.
      expect(flushed.chat.items()).toEqual([
        { kind: "session_start", tools: 0, seq: 0 },
        { kind: "user", text: "run the command", echo: "pending", images: [] },
      ]);
      expect(flushed.queuedBeforeReady).toBeNull();
      expect(flushed.turn).toBe("running");
      expect(effects).toEqual([
        {
          type: "send_request",
          body: { method: "turn/submit", params: { session: sessionId("s1"), content: [{ type: "text", text: "run the command" }], effort: null } },
        },
      ]);

      // The server's own confirming `UserMessage` reconciles the echo IN PLACE -- it does not
      // become a second row, and `session_start` still precedes it.
      const confirmEvent: Event = {
        seq: 1 as never,
        session: sessionId("s1"),
        at: 0 as never,
        body: {
          surface: {
            type: "user_message",
            step: 0 as never,
            slot: 0,
            origin: "human",
            content: [{ type: "text", text: "run the command" }],
          },
        },
      };
      const [confirmed] = update(flushed, { type: "stream_event", event: confirmEvent });
      expect(confirmed.chat.items()).toEqual([
        { kind: "session_start", tools: 0, seq: 0 },
        { kind: "user", text: "run the command", echo: "confirmed", images: [], seq: 1 },
      ]);
    });

    it("a transport drop clears a deferred draft with a visible notice, rather than silently forgetting it or sending it late", () => {
      const notCaughtUp: AppState = {
        ...readyState(),
        entry: { kind: "ready", models: [], summary: summary({ next_seq: 1 as never }) },
        queuedBeforeReady: "run the command",
        connection: { type: "connected" },
      };
      const [after] = update(notCaughtUp, { type: "connection_status", status: { type: "connecting" } });
      expect(after.queuedBeforeReady).toBeNull();
      expect(after.chat.items()).toEqual([
        {
          kind: "warning",
          text: "the connection dropped before the session was ready — your message was not sent; try again once reconnected",
        },
      ]);
    });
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
      outcome: { ok: true, value: { type: "turn_submitted", session: sessionId("s1"), turn: 0 as never } },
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
    // Task 15's own addition: every OTHER `RpcError` (i.e. not the narrow no-provider shape)
    // keeps its typed rendering (spec §8.1), alongside the failed echo.
    expect(failState.chat.items()).toEqual([
      { kind: "user", text: "hello", echo: "failed", images: [] },
      { kind: "error", error: { code: -1, message: "no active turn", data: null } },
    ]);
    expect(failState.lastRequestFailed).toBe(true);
  });

  // concurrent-turns-plan.md Task 6/7 (concurrent-turns.md §4.3): `ErrorData::TurnInFlight` is a
  // brand-new `turn/submit` refusal (the busy-session case), and `web/` has no total record or
  // guard over `ErrorData` (CLAUDE.md's own recorded observation, web-client.md §3.3's second
  // finding) -- this test proves the new kind needs no special-casing here: it falls through the
  // exact same "every OTHER RpcError keeps its typed rendering" branch the test immediately
  // above already exercises for `no_active_turn`. The per-session queue-instead-of-fail behaviour
  // spec §9.1 item 1 describes for THIS kind specifically is Task 10's (per-session turn state),
  // not this task's.
  it("a turn_in_flight failure keeps its typed rendering too, the same as any other RpcError", () => {
    const failing = { ...readyState(), turn: "running" as const };
    failing.chat.pushPendingEcho("hello");
    const [failState] = update(failing, {
      type: "rpc_reply",
      outcome: { ok: false, error: { code: -32010, message: "turn already in flight", data: { kind: "turn_in_flight", session: sessionId("s1") } } },
    });
    expect(failState.turn).toBe("idle");
    expect(failState.chat.items()).toEqual([
      { kind: "user", text: "hello", echo: "failed", images: [] },
      { kind: "error", error: { code: -32010, message: "turn already in flight", data: { kind: "turn_in_flight", session: sessionId("s1") } } },
    ]);
    expect(failState.lastRequestFailed).toBe(true);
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
      const [, decideEffects] = update(state, { type: "approval_decide", card: state.approvals[0], decision });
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
    const [afterAnswer, decideEffects] = update(afterSecond, { type: "approval_decide", card: afterSecond.approvals[0], decision: "allow_once" });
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

// F1 fix (HIGH, adversarial review 2026-08-29, batch W6): a capability downgrade on reconnect
// used to leave an armed takeover that answers on the wire. Scenario, verbatim from the
// finding: server advertises Approvals -> approval/request opens a takeover -> the socket
// drops -> the reconnect handshake advertises v1_without_loop -> `case "connected"` used to
// overwrite `state.connected` unconditionally while `state.approvals` survived untouched, so
// `ApprovalTakeover` stayed mounted with its document-level listener armed, and the next
// a/A/d/Esc wrote `approval/respond` to a peer that never advertised the capability (Constraint
// 2 outbound violation; the tui §10 hole, from the other side).
describe("capability downgrade on reconnect does not leave an armed approval takeover (F1)", () => {
  it("end to end: request -> downgrade reconnect -> a keypress never reaches the wire", () => {
    // 1. Server advertises Approvals; a request opens (queues) a takeover.
    const withControls = { ...readyState(), connected: connectedWithControls() };
    const [afterRequest] = update(withControls, {
      type: "approval_request",
      approval: 0 as ApprovalId,
      session: sessionId("s1"),
      request: approvalPrompt(),
    });
    expect(afterRequest.approvals).toHaveLength(1);

    // 2. The socket drops and reconnects; the new handshake advertises v1_without_loop (no
    // Approvals). `entry.kind` is already "ready" (not "idle"), so this is the RECONNECT path,
    // not the first-connection path.
    const [afterDowngrade] = update(afterRequest, { type: "connected", connected: connected() });

    // THE FIX'S FIRST HALF: the surviving queued approval must be failed/cleared, not left
    // armed -- a takeover with nothing behind it cannot answer on the wire regardless of what
    // the (now-unreachable) component does with it.
    expect(afterDowngrade.approvals).toEqual([]);
    const said = afterDowngrade.chat.items().map((i) => (i.kind === "warning" ? i.text : "")).join(" ");
    expect(said).toContain("Approvals");

    // 3. THE PROBE (the finding's own wording): even if a keypress somehow still reached the
    // reducer with an approval decision, it must produce NO `send_control` effect -- proven
    // directly against the post-downgrade state, so this assertion stands on its own even if
    // step 2's clearing were somehow incomplete (defense in depth, the fix's second half).
    const [, decideEffects] = update(afterDowngrade, { type: "approval_decide", card: afterDowngrade.approvals[0], decision: "allow_once" });
    expect(decideEffects).toEqual([]);
  });

  it("approval_decide is gated on approvalsServed directly, even if the queue was never cleared", () => {
    // A contrived state that should not arise once the "connected" case above clears the queue
    // on downgrade -- constructed directly to prove `approval_decide` ALSO refuses on its own
    // (Global Constraint 2's outbound half: "no approval/respond is constructible when
    // Approvals is unserved"), independent of whatever else failed to clear the queue.
    const seeded: AppState = {
      ...readyState(), // base fixture: `connected()` does NOT serve Approvals.
      approvals: [{ approval: 0 as ApprovalId, session: sessionId("s1"), prompt: approvalPrompt() }],
    };
    const [state, effects] = update(seeded, { type: "approval_decide", card: seeded.approvals[0], decision: "allow_once" });
    expect(effects).toEqual([]);
    const said = state.chat.items().map((i) => (i.kind === "warning" ? i.text : "")).join(" ");
    expect(said).toContain("Approvals");
  });

  it("a reconnect that KEEPS Approvals served does not touch a surviving queue", () => {
    const withControls = { ...readyState(), connected: connectedWithControls() };
    const [afterRequest] = update(withControls, {
      type: "approval_request",
      approval: 0 as ApprovalId,
      session: sessionId("s1"),
      request: approvalPrompt(),
    });
    const [afterReconnect] = update(afterRequest, { type: "connected", connected: connectedWithControls() });
    expect(afterReconnect.approvals).toEqual(afterRequest.approvals); // untouched -- still served.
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
    const [state, effects] = update(running, { type: "approval_decide", card: running.approvals[0], decision });
    expect(effects).toEqual([
      { type: "send_control", body: { method: "approval/respond", params: { approval: 7, decision } } },
    ]);
    expect(state.turn).toBe("running"); // the slot is UNTOUCHED by the control reply.
    expect(state.approvals).toEqual([]);
  });
});

// Test (7): an ApprovalDecided journal event for the OPEN call closes the takeover with the
// "decided elsewhere" notice (spec §7.5's case (b)).
//
// F5 fix (MEDIUM, adversarial review 2026-08-29): `reducer.ts`'s `dismissDecided` call had NO
// `approvalsServed` guard -- protocol-amendments-gui.md §5.3's rule ("the capability that gates
// an affordance gates EVERY inbound datum whose only use is that affordance") binds
// `ApprovalDecided` exactly like it binds `approval/resolved`. Every fixture below now uses
// `connectedWithControls()` (flipped from the base `readyState()`, which does NOT serve
// Approvals) so these tests actually exercise the SERVED path -- under the base fixture, the
// gate added below would refuse and neither test's assertions would have anything to observe.
describe("stream_event carrying an ApprovalDecided journal event (spec §7.5's case (b))", () => {
  it("closes the open takeover and renders a decided-elsewhere notice naming the decision", () => {
    const seeded: AppState = {
      ...readyState(),
      connected: connectedWithControls(),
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
      connected: connectedWithControls(),
      approvals: [
        { approval: 0 as ApprovalId, session: sessionId("s1"), prompt: approvalPrompt({ call: "toolu_9" as ToolCallId }) },
        { approval: 1 as ApprovalId, session: sessionId("s1"), prompt: approvalPrompt({ call: "toolu_10" as ToolCallId }) },
      ],
    };
    const [state] = update(seeded, { type: "stream_event", event: approvalDecidedEvent("toolu_10", "cancelled") });
    expect(state.approvals).toEqual([seeded.approvals[0]]);
    expect(state.chat.items().some((i) => i.kind === "notice")).toBe(false);
  });

  // THE NEW UNSERVED COUNTER-CASE (F5's own fix text): mirrors
  // `an unadvertised approval/resolved is refused and dismisses nothing` exactly, for the
  // JOURNAL-event dismissal path instead of the notification path.
  it("an unadvertised ApprovalDecided is refused with a banner and dismisses NOTHING", () => {
    const seeded: AppState = {
      ...readyState(), // base fixture: does NOT serve Approvals.
      approvals: [{ approval: 0 as ApprovalId, session: sessionId("s1"), prompt: approvalPrompt({ call: "toolu_9" as ToolCallId }) }],
    };
    const [state] = update(seeded, { type: "stream_event", event: approvalDecidedEvent("toolu_9", "timed_out") });

    // The takeover is UNCHANGED -- still open, still exactly the same entry.
    expect(state.approvals).toEqual(seeded.approvals);

    // Refused LOUDLY, naming the capability -- mirrors the notification-side gate exactly.
    const warnings = state.chat.items().map((i) => (i.kind === "warning" ? i.text : "")).join(" ");
    expect(warnings).toContain("Approvals");

    // And no "decided elsewhere" notice -- the gate fires before the dismissal logic that
    // would have produced one.
    const notices = state.chat.items().map((i) => (i.kind === "notice" ? i.text : "")).join(" ");
    expect(notices).not.toContain("decided elsewhere");
  });
});

// Task 13's "two clients, one approval": the `ApprovalRecorded` control reply names the decision
// this client itself sent (`answered_approvals`'s own bookkeeping, `app.rs:1023-1028`).
describe("control_reply for approval/respond", () => {
  it("never answers a background session or a replacement prompt, even with matching tool IDs", () => {
    const background = { approval: 2 as ApprovalId, session: sessionId("s2"), prompt: approvalPrompt() };
    const shown = { ...background, session: sessionId("s1"), approval: 3 as ApprovalId };
    const next = { ...shown, approval: 4 as ApprovalId, prompt: approvalPrompt({ call: "later" as ToolCallId }) };
    const state = { ...readyState(), connected: connectedWithControls(), approvals: [background, shown, next] };
    const answer = { type: "approval_decide", card: shown, decision: "allow_once" } as const;
    expect(update(state, { ...answer, card: background })[1]).toEqual([]);
    expect(update(state, { ...answer, card: next })[1]).toEqual([]);
    const [updated, effects] = update(state, answer);
    expect(effects).toEqual([{ type: "send_control", body: { method: "approval/respond", params: { approval: 3, decision: "allow_once" } } }]);
    expect(updated.approvals).toEqual([background, next]);
    expect(update(updated, answer)[1]).toEqual([]);
    const [otherClient] = update(state, { type: "stream_event", event: approvalDecidedEvent(String(shown.prompt.call), "deny") });
    expect(otherClient.approvals).toEqual([background, next]);
  });

  it("retires an approval reply without duplicating the journal decision in chat", () => {
    const running: AppState = {
      ...readyState(),
      connected: connectedWithControls(),
      turn: "running",
      approvals: [{ approval: 3 as ApprovalId, session: sessionId("s1"), prompt: approvalPrompt() }],
    };
    const [afterDecide] = update(running, { type: "approval_decide", card: running.approvals[0], decision: "allow_always" });
    expect(afterDecide.answeredApprovals).toEqual([[3, "allow_always", "s1"]]);

    const [state, effects] = update(afterDecide, {
      type: "control_reply",
      method: "approval/respond",
      outcome: { ok: true, value: { type: "approval_recorded", approval: 3 as ApprovalId } },
    });
    expect(effects).toEqual([]);
    expect(state.answeredApprovals).toEqual([]);
    const said = state.chat.items().map((i) => (i.kind === "notice" ? i.text : "")).join(" ");
    expect(said).toBe("");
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
      outcome: { ok: true, value: { type: "turn_submitted", session: sessionId("s1"), turn: 0 as never } },
    });
    expect(drained.queuedSubmit).toBeNull();
    expect(drained.turn).toBe("running"); // the drained line occupies the slot again.
    expect(effects).toEqual([
      {
        type: "send_request",
        body: { method: "turn/submit", params: { session: sessionId("s1"), content: [{ type: "text", text: "queued line" }], effort: null } },
      },
    ]);
    // Still exactly one echo for "queued line" -- the drain never re-echoes it.
    const echoesOfQueuedLine = drained.chat.items().filter((i) => i.kind === "user" && i.text === "queued line");
    expect(echoesOfQueuedLine).toHaveLength(1);
    // The sidebar refresh this same `rpc_reply` branch fires when nothing is queued (below) must
    // NOT also fire here -- the drain wins precedence, per the fix's own ordering: (1) a queued
    // submit drains, (2) only otherwise does the reply ask for a fresh `session/list`. No
    // `awaiting_refresh_sessions` stashed alongside the drain.
    expect(drained.pendingIntent).toBeNull();
  });
});

// Test (5): Esc's three-way decision -- `interrupt_turn`'s own served/unserved branch, and the
// idle no-op it never reaches (that half is `ui/Composer.tsx`'s own local `setText("")`,
// pinned in `steering.test.ts`'s `escapeIntent` coverage instead, since it touches no reducer
// state at all).
describe("interrupt_turn (App::interrupt_turn, app.rs:1001-1021, ported)", () => {
  it("running and Steering served: sends turn/interrupt on the control path with transient feedback", () => {
    const running: AppState = { ...readyState(), connected: connectedWithControls(), turn: "running" };
    const [state, effects] = update(running, { type: "interrupt_turn" });
    expect(effects).toEqual([
      { type: "send_control", body: { method: "turn/interrupt", params: { session: sessionId("s1") } } },
    ]);
    expect(state.turn).toBe("running"); // untouched -- the interrupt is a CONTROL frame.
    expect(state.stopping).toBe(sessionId("s1"));
    expect(update(state, { type: "interrupt_turn" })[1]).toEqual([]);
    expect(state.chat.items().some((i) => i.kind === "notice")).toBe(false);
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

  it("the ack stays transient until the one terminal event", () => {
    const running: AppState = { ...readyState(), connected: connectedWithControls(), turn: "running" };
    const [afterSend] = update(running, { type: "interrupt_turn" });
    const [state, effects] = update(afterSend, {
      type: "control_reply",
      method: "turn/interrupt",
      outcome: { ok: true, value: { type: "interrupted", session: sessionId("s1") } },
    });
    expect(effects).toEqual([]);
    expect(state.stopping).toBe(sessionId("s1"));
    const [ended] = update(state, { type: "stream_event", event: turnEndedEvent(2, "aborted") });
    expect(ended.stopping).toBeNull();
    expect(ended.chat.items().map((i) => i.kind)).toEqual(["turn_note"]);
  });

  it("keeps late Stop errors in their own session and releases the control on rejection", () => {
    const running: AppState = { ...readyState(), connected: connectedWithControls(), turn: "running" };
    const [sent] = update(running, { type: "interrupt_turn" });
    const rejected = {
      type: "control_reply", method: "turn/interrupt",
      outcome: { ok: false, error: { code: -1, message: "Stop refused", data: null } },
    } as const;
    const [late] = update(sent, { ...rejected, interruptSession: sessionId("elsewhere") });
    expect(late.stopping).toBe(sessionId("s1"));
    expect(late.chat.items()).toEqual([]);
    const [failed] = update(late, { ...rejected, interruptSession: sessionId("s1") });
    expect(failed.stopping).toBeNull();
    expect(failed.chat.items()).toEqual([{ kind: "error", error: rejected.outcome.error }]);
    expect(update(failed, { type: "interrupt_turn" })[1]).toHaveLength(1);
  });

  it("reports completion winning the race once, even with a late acknowledgment", () => {
    const running: AppState = { ...readyState(), connected: connectedWithControls(), turn: "running" };
    const [sent] = update(running, { type: "interrupt_turn" });
    const [ended] = update(sent, { type: "stream_event", event: turnEndedEvent(2) });
    const [late] = update(ended, {
      type: "control_reply", method: "turn/interrupt",
      outcome: { ok: true, value: { type: "interrupted", session: sessionId("s1") } },
    });
    expect(late.stopping).toBeNull();
    expect(late.chat.items()).toEqual([{ kind: "notice", text: "The response finished before Stop took effect." }]);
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

// Test (7): TurnEndReason::Aborted renders "Stopped" and Interrupted renders "the harness
// stopped between steps" -- the two must not share wording (spec §8.3).
describe("turnNoteText (spec §8.3: Aborted and Interrupted must not share wording)", () => {
  it("gives Aborted and Interrupted distinct sentences", () => {
    const aborted = turnNoteText("aborted");
    const interrupted = turnNoteText("interrupted");
    expect(aborted).not.toBe(interrupted);
    expect(aborted).toContain("Stopped");
    expect(interrupted).toContain("harness stopped between steps");
  });

  it("covers every TurnEndReason with a distinct sentence", () => {
    const reasons: Array<Parameters<typeof turnNoteText>[0]> = ["completed", "aborted", "interrupted", "error", "max_steps"];
    const sentences = reasons.map(turnNoteText);
    expect(new Set(sentences).size).toBe(reasons.length);
  });
});

// F9 fix (design, adversarial review 2026-08-29): `state.turn` conflated slot occupancy with
// turn-running, diverging the instant ANOTHER connected client starts a turn on the same
// session (fan-out): this tab would show idle, offer no Stop button, and let `Esc` do nothing,
// even though a turn genuinely IS running. Fixed by deriving a NEW `turnRunning` field from the
// event stream's own `TurnStarted`/`TurnEnded` journal frames (every subscribed client receives
// them, regardless of who started the turn), while keeping `turn` itself as this client's own
// slot-occupancy flag. `turnIsRunning` is the union of the two -- THIS client's own optimistic
// local echo keeps working exactly as before (`turn === "running"` alone), and a bystander's
// view is now honest too (`turnRunning` alone, event-sourced).
function turnStartedEvent(seq: number, at = 1000): Event {
  return {
    seq: seq as never,
    session: sessionId("s1"),
    at: at as never,
    body: { journal: { type: "turn_started", turn: 0 as never, trigger: "user" as never } },
  };
}

function turnEndedEvent(seq: number, reason: TurnEndReason = "completed"): Event {
  return {
    seq: seq as never,
    session: sessionId("s1"),
    at: 2000 as never,
    body: { journal: { type: "turn_ended", turn: 0 as never, reason } },
  };
}

// concurrent-turns-plan.md Task 6 opened a window this client had never had before, and
// `runtime/reducer.ts`'s `awaitingTurnStart` is what closes it. `turn/submit` answers at
// ACCEPTANCE (docs/design/concurrent-turns.md §2.4), so the reply frees this client's own slot
// a full round trip BEFORE the `turn_started` journal event arrives. Between the two, a turn is
// genuinely starting and neither of `turnIsRunningFor`'s two ORIGINAL terms is true.
describe("the acceptance gap: a turn that has been accepted but has not yet started still reads as running", () => {
  it("stays running across the acceptance reply, and hands over to the journal at turn_started", () => {
    const [afterSubmit] = update(readyState(), { type: "submit_turn", text: "hello" });
    expect(turnIsRunning(afterSubmit)).toBe(true); // the optimistic slot.
    expect(afterSubmit.awaitingTurnStart).toBe(sessionId("s1"));

    // THE GAP: the reply lands at acceptance. The slot is genuinely free again -- and the turn
    // has not started. Without `awaitingTurnStart` this read `false`.
    const [afterReply] = update(afterSubmit, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "turn_submitted", session: sessionId("s1"), turn: 0 as never } },
    });
    expect(afterReply.turn).toBe("idle");
    expect(afterReply.turnBySession.get(sessionId("s1"))?.running).toBeUndefined();
    expect(turnIsRunning(afterReply)).toBe(true);

    // `turn_started` hands the fact over to the journal-derived term and the stand-in is dropped.
    const [afterStart] = update(afterReply, { type: "stream_event", event: turnStartedEvent(1) });
    expect(afterStart.awaitingTurnStart).toBeNull();
    expect(turnIsRunning(afterStart)).toBe(true);

    const [afterEnd] = update(afterStart, { type: "stream_event", event: turnEndedEvent(2) });
    expect(afterEnd.awaitingTurnStart).toBeNull();
    expect(turnIsRunning(afterEnd)).toBe(false);
  });

  it("a turn short enough that turn_ended arrives without this client ever seeing turn_started still settles to idle", () => {
    const [afterSubmit] = update(readyState(), { type: "submit_turn", text: "hello" });
    const [afterReply] = update(afterSubmit, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "turn_submitted", session: sessionId("s1"), turn: 0 as never } },
    });
    const [afterEnd] = update(afterReply, { type: "stream_event", event: turnEndedEvent(2) });
    expect(afterEnd.awaitingTurnStart).toBeNull();
    expect(turnIsRunning(afterEnd)).toBe(false);
  });

  it("a FAILED turn/submit reply clears it outright -- nothing was accepted, so nothing is starting", () => {
    const [afterSubmit] = update(readyState(), { type: "submit_turn", text: "hello" });
    const [afterFailure] = update(afterSubmit, {
      type: "rpc_reply",
      outcome: { ok: false, error: { code: -32010, message: "turn already in flight", data: { kind: "turn_in_flight", session: sessionId("s1") } } },
    });
    expect(afterFailure.awaitingTurnStart).toBeNull();
    expect(turnIsRunning(afterFailure)).toBe(false);
  });

  it("a second Enter inside the gap is NOT routed as a fresh ordinary submit (which the daemon would refuse -32010)", () => {
    const steerable = { ...readyState(), connected: connectedWithControls() };
    const [afterSubmit] = update(steerable, { type: "submit_turn", text: "first" });
    const [inGap] = update(afterSubmit, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "turn_submitted", session: sessionId("s1"), turn: 0 as never } },
    });

    const [, effects] = update(inGap, { type: "submit_turn", text: "second" });
    // Steering is served here, so the honest route is `turn/steer` on the CONTROL path -- never a
    // second `turn/submit` into a session the daemon knows is already busy.
    expect(effects).toEqual([
      {
        type: "send_control",
        body: {
          method: "turn/steer",
          params: { session: sessionId("s1"), channel: "steer", drain: "one_at_a_time", content: [{ type: "text", text: "second" }] },
        },
      },
    ]);
  });

  it("a session switch drops it -- a submit outstanding on the session just left is not a turn starting on the new one", () => {
    const [afterSubmit] = update(readyState(), { type: "submit_turn", text: "hello" });
    expect(afterSubmit.awaitingTurnStart).toBe(sessionId("s1"));
    const [afterLoss] = update(afterSubmit, { type: "connection_status", status: { type: "offline" } });
    expect(afterLoss.awaitingTurnStart).toBeNull();
  });
});

describe("turnIsRunning / turnRunning (F9: derived from TurnStarted/TurnEnded, not slot occupancy)", () => {
  it("a bystander tab (its own slot idle) correctly reports running once TurnStarted streams in", () => {
    const bystander = readyState(); // turn: "idle" -- this tab sent nothing itself.
    expect(turnIsRunning(bystander)).toBe(false);

    const [afterStart] = update(bystander, { type: "stream_event", event: turnStartedEvent(1, 12345) });
    expect(afterStart.turn).toBe("idle"); // OUR OWN slot is still untouched.
    expect(afterStart.turnBySession.get(sessionId("s1"))?.running).toBe(true);
    expect(turnIsRunning(afterStart)).toBe(true); // the union is what callers actually read.
    expect(afterStart.turnBySession.get(sessionId("s1"))?.since).toBe(12345);

    const [afterEnd] = update(afterStart, { type: "stream_event", event: turnEndedEvent(2) });
    expect(afterEnd.turnBySession.get(sessionId("s1"))?.running).toBe(false);
    expect(afterEnd.turnBySession.get(sessionId("s1"))?.since).toBeNull();
    expect(turnIsRunning(afterEnd)).toBe(false);
  });

  it("this client's OWN optimistic submit still reports running immediately, before any event streams back", () => {
    // The exact scenario an ALREADY-PASSING test elsewhere in this file relies on: `turn`
    // flips the instant `submit_turn` is dispatched, well before a `TurnStarted` event could
    // possibly have arrived. `turnIsRunning` must not regress that.
    const [afterSubmit] = update(readyState(), { type: "submit_turn", text: "hello" });
    expect(afterSubmit.turn).toBe("running");
    expect(afterSubmit.turnBySession.get(sessionId("s1"))?.running).toBeUndefined(); // no event streamed back yet.
    expect(turnIsRunning(afterSubmit)).toBe(true); // still true, via the slot half of the union.
  });

  it("a bystander with Steering served STEERS on submit_turn, even though its own slot is idle", () => {
    const bystander = { ...readyState(), connected: connectedWithControls() };
    const [running] = update(bystander, { type: "stream_event", event: turnStartedEvent(1) });
    expect(running.turn).toBe("idle"); // still idle -- this tab did not start the turn.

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
    expect(state.turn).toBe("idle"); // the slot stays untouched -- steering never occupies it.
  });

  it("a bystander with Steering UNSERVED queues visibly on submit_turn instead of blindly sending", () => {
    const bystander = readyState(); // base fixture: no `steering` served.
    const [running] = update(bystander, { type: "stream_event", event: turnStartedEvent(1) });

    const [state, effects] = update(running, { type: "submit_turn", text: "queued line" });
    expect(effects).toEqual([]); // nothing goes on the wire -- would be deferred blindly otherwise.
    expect(state.queuedSubmit).toBe("queued line");
    expect(state.chat.items()).toEqual([{ kind: "user", text: "queued line", echo: "pending", images: [] }]);
  });

  it("Esc interrupts a turn another client started, provided Steering is served", () => {
    const bystander = { ...readyState(), connected: connectedWithControls() };
    const [running] = update(bystander, { type: "stream_event", event: turnStartedEvent(1) });
    expect(running.turn).toBe("idle");

    const [state, effects] = update(running, { type: "interrupt_turn" });
    expect(effects).toEqual([
      { type: "send_control", body: { method: "turn/interrupt", params: { session: sessionId("s1") } } },
    ]);
    expect(state.stopping).toBe(sessionId("s1"));
    expect(update(state, { type: "interrupt_turn" })[1]).toEqual([]);
    expect(state.chat.items().some((i) => i.kind === "notice")).toBe(false);
  });

  it("a submit that queued because ANOTHER client's turn was running drains on TurnEnded, not on our own rpc_reply", () => {
    const bystander = readyState();
    const [running] = update(bystander, { type: "stream_event", event: turnStartedEvent(1) });
    const [queued] = update(running, { type: "submit_turn", text: "queued while bystander" });
    expect(queued.turn).toBe("idle"); // never sent -- our own slot was never touched.
    expect(queued.queuedSubmit).toBe("queued while bystander");

    const [drained, effects] = update(queued, { type: "stream_event", event: turnEndedEvent(2) });
    expect(drained.queuedSubmit).toBeNull();
    expect(drained.turn).toBe("running"); // the drained line now occupies OUR OWN slot.
    expect(effects).toEqual([
      {
        type: "send_request",
        body: {
          method: "turn/submit",
          params: { session: sessionId("s1"), content: [{ type: "text", text: "queued while bystander" }], effort: null },
        },
      },
    ]);
    // Still exactly one echo for the queued line -- the drain must not echo it a second time.
    const echoes = drained.chat.items().filter((i) => i.kind === "user" && i.text === "queued while bystander");
    expect(echoes).toHaveLength(1);
  });

  it("TurnEnded does not double-drain when OUR OWN slot already occupies the queued submit's turn", () => {
    // The ordinary (non-bystander) case: our own submit occupies the slot, so `turn ===
    // "running"` already; TurnEnded firing (our own turn ending, streamed) must not ALSO try
    // to drain here -- `rpc_reply`'s own drain (already pinned elsewhere in this file) owns
    // that case, and this path's `turn === "idle"` guard is what keeps the two from racing.
    const running: AppState = { ...readyState(), turn: "running" };
    running.chat.pushPendingEcho("in flight");
    const [queued] = update(running, { type: "submit_turn", text: "second" });
    expect(queued.queuedSubmit).toBe("second");

    const [afterEnd, effects] = update(queued, { type: "stream_event", event: turnEndedEvent(1) });
    // `turn` was "running" (our own slot), not "idle" -- this path's guard leaves the queue
    // alone; `rpc_reply` (not exercised in this test) is what actually drains it.
    expect(afterEnd.queuedSubmit).toBe("second");
    expect(effects).toEqual([]);
  });
});

// THE SIDEBAR'S ROW IS DERIVED FROM THE STREAM, NOT POLLED (rewritten 2026-09-21, the Playwright
// triage after concurrent-turns-plan.md Tasks 4-8 landed).
//
// The claim this block pins is unchanged and is still the coordinator's own live-Ollama finding
// (2026-08-30): **the active session's sidebar row must not go stale as a turn runs and ends.**
// What changed is the MECHANISM, because the premise the old one rested on was deleted by Task 6.
// The old fix issued a background `session/list` the instant `turn/submit` answered -- correct
// only while that answer arrived at COMPLETION. It arrives at ACCEPTANCE now
// (docs/design/concurrent-turns.md §2.4), so the poll fetched a roster that had not changed yet
// AND held the single ordinary slot (Global Constraint 7) across the turn, refusing the human's
// very next click or Enter; the `TurnEnded` arm, whose `!isOrdinarySlotBusy` gate used to exclude
// our own turns for exactly that reason, then fired too, putting a SECOND `session/list` on the
// wire per turn (`web/tests/e2e/subagent.spec.ts`'s `--method-log` diff caught the pair).
//
// So the row's three moving facts -- `updated_at`, `next_seq`, `last_turn` -- are folded out of
// the events this client already receives (`runtime/reducer.ts`'s `rosterRowFromEvent`). No wire
// traffic, nothing stashed in `pendingIntent`, and the row updates DURING a turn rather than only
// after one. The tests below pin BOTH halves: the fact still lands, and nothing is sent to make
// it land.
describe("the sidebar's row is derived from the event stream once a turn runs and ends (finding 1: stale turn count, corrected 2026-08-30; mechanism replaced 2026-09-21)", () => {
  /** `readyState()` with the active session actually PRESENT in the roster -- the base fixture's
   * own `sessions` is `[]` (nothing to derive onto), which is the honest shape for every other
   * test in this file and the wrong one for these. */
  function readyStateWithRoster(): AppState {
    return { ...readyState(), sessions: [summary({ id: sessionId("s1") })] };
  }

  function row(state: AppState): SessionSummary {
    const found = state.sessions.find((s) => s.id === sessionId("s1"));
    if (found === undefined) {
      throw new Error("the fixture's own session is missing from the roster");
    }
    return found;
  }

  it("the real sequence -- submit, the acceptance-time reply, TurnStarted, TurnEnded -- puts NOTHING on the wire beyond the turn/submit itself", () => {
    const [afterSubmit, submitEffects] = update(readyStateWithRoster(), { type: "submit_turn", text: "hello" });
    expect(afterSubmit.turn).toBe("running");
    expect(submitEffects).toEqual([
      { type: "send_request", body: { method: "turn/submit", params: { session: sessionId("s1"), content: [{ type: "text", text: "hello" }], effort: null } } },
    ]);

    // concurrent-turns.md §2.4: the reply lands at ACCEPTANCE, before the turn has run. It frees
    // the slot and must send nothing -- the old poll fired exactly here.
    const [afterReply, replyEffects] = update(afterSubmit, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "turn_submitted", session: sessionId("s1"), turn: 0 as never } },
    });
    expect(afterReply.turn).toBe("idle");
    expect(replyEffects).toEqual([]);
    expect(afterReply.pendingIntent).toBeNull();

    const [afterStart, startEffects] = update(afterReply, { type: "stream_event", event: turnStartedEvent(1) });
    expect(startEffects).toEqual([]);
    const [afterEnd, endEffects] = update(afterStart, { type: "stream_event", event: turnEndedEvent(2) });
    expect(endEffects).toEqual([]);
    expect(afterEnd.pendingIntent).toBeNull();
  });

  it("the row itself is up to date by TurnEnded -- updated_at, next_seq and last_turn, all folded from the events", () => {
    let state = readyStateWithRoster();
    expect(row(state).last_turn).toBeNull();

    [state] = update(state, { type: "stream_event", event: turnStartedEvent(1) });
    // `turn_started` names the turn, so the sidebar's "1 turn" count is right MID-turn, which the
    // poll it replaces could never be.
    expect(row(state).last_turn).toBe(0);
    expect(row(state).next_seq).toBe(2);
    expect(row(state).updated_at).toBe(1000);

    [state] = update(state, { type: "stream_event", event: turnEndedEvent(5) });
    expect(row(state).next_seq).toBe(6);
    expect(row(state).updated_at).toBe(2000);
    expect(row(state).last_turn).toBe(0);
  });

  it("is monotonic: a replayed backlog after a reattach never walks the row backwards", () => {
    const fresh = summary({ id: sessionId("s1"), next_seq: 40 as never, updated_at: 9000 as never, last_turn: 7 as never });
    const state: AppState = { ...readyState(), sessions: [fresh] };

    // An OLD event, replayed from `Seq(0)` the way `stream/subscribe` replays one.
    const [afterReplay] = update(state, { type: "stream_event", event: turnStartedEvent(2, 10) });
    expect(afterReplay.sessions[0]).toEqual(fresh);
    // The identity check, not merely a deep-equality one: nothing moved, so nothing was copied.
    expect(afterReplay.sessions).toBe(state.sessions);
  });

  it("a BYSTANDER's turn ending on our active session updates the row too, and still sends nothing", () => {
    const [afterEnd, effects] = update(readyStateWithRoster(), { type: "stream_event", event: turnEndedEvent(1) });
    expect(effects).toEqual([]);
    expect(afterEnd.pendingIntent).toBeNull();
    expect(row(afterEnd).next_seq).toBe(2);
  });

  it("an event for a session this client has no row for changes nothing and allocates nothing", () => {
    const state = readyStateWithRoster();
    const foreign: Event = { ...turnEndedEvent(1), session: sessionId("s2") };
    const [next, effects] = update(state, { type: "stream_event", event: foreign });
    expect(effects).toEqual([]);
    expect(next.sessions).toBe(state.sessions);
  });

  it("a queued line still drains on TurnEnded, with no competing request alongside it", () => {
    const bystander = readyStateWithRoster();
    const [running] = update(bystander, { type: "stream_event", event: turnStartedEvent(1) });
    const [queued] = update(running, { type: "submit_turn", text: "queued while bystander" });

    const [drained, effects] = update(queued, { type: "stream_event", event: turnEndedEvent(2) });
    expect(drained.queuedSubmit).toBeNull();
    expect(effects).toEqual([
      {
        type: "send_request",
        body: { method: "turn/submit", params: { session: sessionId("s1"), content: [{ type: "text", text: "queued while bystander" }], effort: null } },
      },
    ]);
    expect(drained.pendingIntent).toBeNull();
  });

  it("a queued line still takes the reply's right of way -- the reply drains it and sends nothing else", () => {
    const [afterSubmit] = update(readyStateWithRoster(), { type: "submit_turn", text: "first" });
    const [afterQueued] = update(afterSubmit, { type: "submit_turn", text: "second" });
    expect(afterQueued.queuedSubmit).toBe("second");

    const [afterReply, effects] = update(afterQueued, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "turn_submitted", session: sessionId("s1"), turn: 0 as never } },
    });
    expect(afterReply.queuedSubmit).toBeNull();
    expect(afterReply.turn).toBe("running");
    expect(effects).toEqual([
      {
        type: "send_request",
        body: { method: "turn/submit", params: { session: sessionId("s1"), content: [{ type: "text", text: "second" }], effort: null } },
      },
    ]);
    expect(afterReply.pendingIntent).toBeNull();
  });

  it("an unrelated chain in flight is left exactly as it was -- this path never touches pendingIntent at all", () => {
    const busy: AppState = { ...readyStateWithRoster(), pendingIntent: { kind: "awaiting_close" } };
    const [next, effects] = update(busy, { type: "stream_event", event: turnEndedEvent(1) });
    expect(effects).toEqual([]);
    expect(next.pendingIntent).toEqual({ kind: "awaiting_close" });
  });
});

// ui-mac-native-plan.md T1b: `rosterRowFromEvent` keeps one MORE fact on the row current from the
// stream -- `SessionSummary.title`, the first line of the session's first human prompt. The server
// answers it on `session/create`/`resume`/`list` (`crates/server/src/title.rs`), and a brand-new
// session's row arrives with `null`, so without this fold the sidebar would show no task title
// until some later refresh. The rule itself (`projection/title.ts`'s `sessionTitle`) is pinned in
// `title.test.ts`; THESE tests pin which events may apply it and when a title must be left alone.

/** A `UserMessage` surface event of the given `origin` -- `session` defaults to `"s1"`,
 * `readyState()`'s own active session, like `todoUpdatedEvent`/`turnStartedEvent`. */
function userMessageEvent(
  seq: number,
  origin: UserOrigin,
  content: ContentBlock[],
  session: SessionId = sessionId("s1"),
): Event {
  return {
    seq: seq as never,
    session,
    at: 0 as never,
    body: { surface: { type: "user_message", step: { turn: 0 as never, step: 0 }, slot: 0, origin, content } },
  };
}

describe("the sidebar row's title is filled from the first human UserMessage (ui-mac-native-plan.md T1b)", () => {
  const text = (value: string): ContentBlock => ({ type: "text", text: value });
  const image = (): ContentBlock => ({ type: "image", hash: "a".repeat(64), mime: "image/png", width: 1, height: 1 });

  /** `readyState()` with its own session present in the roster and, unless a test says otherwise,
   * UNTITLED -- the shape `session/create` hands back for a session with no prompt yet. */
  function untitled(overrides: Partial<SessionSummary> = {}): AppState {
    return { ...readyState(), sessions: [summary({ id: sessionId("s1"), title: null, ...overrides })] };
  }

  function titleOf(state: AppState, id: SessionId = sessionId("s1")): string | null {
    const found = state.sessions.find((s) => s.id === id);
    if (found === undefined) {
      throw new Error(`the fixture's roster has no row for ${id}`);
    }
    return found.title;
  }

  function apply(state: AppState, event: Event): AppState {
    const [next, effects] = update(state, { type: "stream_event", event });
    // Deriving a title is local: it must never put a request on the wire.
    expect(effects).toEqual([]);
    return next;
  }

  it("a fresh session's null title is filled from its first human message", () => {
    let state = untitled();
    // Nothing before the human message may name the session -- neither the preamble nor the turn
    // opening.
    state = apply(state, preambleEvent(0));
    state = apply(state, turnStartedEvent(1));
    expect(titleOf(state)).toBeNull();

    state = apply(state, userMessageEvent(2, "human", [text("Investigate system gaps")]));
    expect(titleOf(state)).toBe("Investigate system gaps");
  });

  it("applies projection/title.ts's rule: the first non-blank line, capped, nothing else", () => {
    expect(titleOf(apply(untitled(), userMessageEvent(1, "human", [text("\n\n  Fix the flaky test\nthen run everything")])))).toBe(
      "Fix the flaky test",
    );
    expect(titleOf(apply(untitled(), userMessageEvent(1, "human", [text("x".repeat(80))])))).toBe("x".repeat(50));
  });

  it("a second human message does not replace it", () => {
    let state = untitled();
    state = apply(state, userMessageEvent(1, "human", [text("first prompt")]));
    state = apply(state, userMessageEvent(2, "human", [text("second prompt")]));
    expect(titleOf(state)).toBe("first prompt");
  });

  it("a replayed backlog names the row from its FIRST human message, not its last", () => {
    // `stream/subscribe` replays the log from Seq(0): the whole conversation arrives in order
    // after a reattach, and the row must settle on the first prompt it passes.
    let state = untitled();
    for (const [seq, prompt] of [
      [1, "first prompt"],
      [2, "second prompt"],
      [3, "third prompt"],
    ] as const) {
      state = apply(state, userMessageEvent(seq, "human", [text(prompt)]));
    }
    expect(titleOf(state)).toBe("first prompt");
  });

  it("a title the server sent is never overwritten, even by a human message", () => {
    const state = apply(untitled({ title: "Named by the server" }), userMessageEvent(1, "human", [text("something else entirely")]));
    expect(titleOf(state)).toBe("Named by the server");
  });

  it("a skill-origin message does not set it -- the catalog and the expansion precede the human's own line", () => {
    let state = untitled();
    state = apply(state, userMessageEvent(1, "skill", [text("Available skills: code-review")]));
    state = apply(state, userMessageEvent(2, "skill", [text("Review the diff: src/auth.rs")]));
    expect(titleOf(state)).toBeNull();

    state = apply(state, userMessageEvent(3, "human", [text("please go")]));
    expect(titleOf(state)).toBe("please go");
  });

  it("a steer-origin message does not set it, though the chat projection groups steer with human", () => {
    const state = apply(untitled(), userMessageEvent(1, "steer", [text("actually, stop and do this instead")]));
    expect(titleOf(state)).toBeNull();
  });

  it.each(["follow_up", "project_instructions", "synthetic"] as const)("a %s-origin message does not set it either", (origin) => {
    const state = apply(untitled(), userMessageEvent(1, origin, [text("text that would make a perfectly good title")]));
    expect(titleOf(state)).toBeNull();
  });

  it("an image-only human message leaves it null", () => {
    const state = apply(untitled(), userMessageEvent(1, "human", [image()]));
    expect(titleOf(state)).toBeNull();
  });

  it("an image-only human message, then a text one: the text one names the session", () => {
    // The rule both sides share (`projection/title.ts`'s header): the title comes from the first
    // human message whose derived title is non-null. The server's `SessionStore::find_human_message`
    // walks the human messages the same way, so the next `session/list` answer agrees with this row
    // instead of flickering it back to null.
    let state = untitled();
    state = apply(state, userMessageEvent(1, "human", [image()]));
    expect(titleOf(state)).toBeNull();

    state = apply(state, userMessageEvent(2, "human", [text("Fix the flaky test\nthen run everything")]));
    expect(titleOf(state)).toBe("Fix the flaky test");
  });

  it("a human message only reaches the row of the session it names", () => {
    const both: AppState = {
      ...readyState(),
      sessions: [summary({ id: sessionId("s1") }), summary({ id: sessionId("s2") })],
    };
    const state = apply(both, userMessageEvent(1, "human", [text("for s2 only")], sessionId("s2")));
    expect(titleOf(state, sessionId("s2"))).toBe("for s2 only");
    expect(titleOf(state, sessionId("s1"))).toBeNull();
  });

  it("a human message for a session with no row changes nothing and allocates nothing", () => {
    const state = untitled();
    const next = apply(state, userMessageEvent(1, "human", [text("nobody's row")], sessionId("s2")));
    expect(next.sessions).toBe(state.sessions);
  });

  it("keeps the no-allocation fast path: a human message that moves nothing returns the same array", () => {
    // A row already past this event on every counter (a backlog replayed over a fresher summary,
    // exactly the monotonic test above), so the only thing that COULD move is the title.
    const ahead = { next_seq: 40 as never, updated_at: 9000 as never, last_turn: 7 as never };
    const alreadyTitled = untitled({ ...ahead, title: "kept" });
    expect(apply(alreadyTitled, userMessageEvent(2, "human", [text("replayed")])).sessions).toBe(alreadyTitled.sessions);

    // An image-only prompt derives `null`, which is what the row already holds: still no copy.
    const imageOnly = untitled(ahead);
    expect(apply(imageOnly, userMessageEvent(2, "human", [image()])).sessions).toBe(imageOnly.sessions);
  });

  it("fills the title even when nothing else about the row moves -- the title is a fact of its own", () => {
    // A row already past this event on every counter, but still untitled (the server's own answer
    // can be `null` -- `title`'s doc names a failed read as one honest case). The title fill must
    // not ride on `next_seq`/`updated_at`/`last_turn` moving with it.
    const state = untitled({ next_seq: 40 as never, updated_at: 9000 as never, last_turn: 7 as never });
    const next = apply(state, userMessageEvent(2, "human", [text("replayed first prompt")]));
    expect(next.sessions).not.toBe(state.sessions);
    expect(titleOf(next)).toBe("replayed first prompt");
    expect(next.sessions[0]).toEqual({ ...state.sessions[0], title: "replayed first prompt" });
  });

  it("a title that does fill changes the row in a new array and leaves the old array alone", () => {
    const before = untitled();
    const after = apply(before, userMessageEvent(1, "human", [text("fresh title")]));
    expect(after.sessions).not.toBe(before.sessions);
    expect(titleOf(before)).toBeNull();
    expect(titleOf(after)).toBe("fresh title");
  });
});

describe("canStopButton (F6: the Stop-button gate, extracted and independently testable)", () => {
  it("is false with no turn running at all, even with Steering served", () => {
    const idle = { ...readyState(), connected: connectedWithControls(), turn: "idle" as const };
    expect(canStopButton(idle)).toBe(false);
  });

  it("is false while a turn runs but Steering is UNSERVED -- the exact mutation this finding names", () => {
    const running: AppState = { ...readyState(), turn: "running" }; // base fixture: no steering.
    expect(canStopButton(running)).toBe(false);
  });

  it("is true only when BOTH a turn is running AND Steering is served", () => {
    const running: AppState = { ...readyState(), connected: connectedWithControls(), turn: "running" };
    expect(canStopButton(running)).toBe(true);
  });

  it("is true for a BYSTANDER tab too, once TurnStarted streams in (F9)", () => {
    const bystander = { ...readyState(), connected: connectedWithControls() };
    const [running] = update(bystander, { type: "stream_event", event: turnStartedEvent(1) });
    expect(running.turn).toBe("idle");
    expect(canStopButton(running)).toBe(true);
  });
});

// =========================================================================================
// Task 15/16: sidebar, status vocabulary, commands, honest states, reconnect/rehydration.
// =========================================================================================

function model(overrides: Partial<ModelProfileView> = {}): ModelProfileView {
  return { name: "default", model_tag: "gpt-4o", dialect: "openai", base_url: "http://x", efforts: [], default_effort: null, ...overrides };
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
    // ui-mac-native-plan.md T1: `SessionSummary.title`, `null` by default (see `readyState()`).
    title: null,
    // permission-modes-plan.md Task 5/8 (permission-modes.md §5.2, Ruling P7): `null` is the
    // honest default here too, the same "not measured by this fixture" shape `context_window`'s
    // own default already uses.
    mode: null,
    ...overrides,
  };
}

function metricTokensEvent(
  seq: number,
  sample: { input: number; output: number; cache_read: number; cache_write: number },
): Event {
  return {
    seq: seq as never,
    session: sessionId("s1"),
    at: 0 as never,
    body: { journal: { type: "metric", sample: { metric: "tokens", model: "m", ...sample } } },
  };
}

function storageError(detail: string): RpcError {
  return { code: -32005, message: "storage error", data: { kind: "storage", detail, io_kind: null } };
}

/** `JournalEvent::TodoUpdated` (todo-plan.md Task 7, docs/design/todo.md §6.2) -- `session`
 * defaults to `"s1"`, `readyState()`'s own active session, so a test opts INTO a foreign session
 * explicitly (matching `turnEndedEvent`'s own "foreign" test precedent just above) rather than
 * this fixture silently producing one. */
function todoUpdatedEvent(seq: number, todos: TodoItem[], session: SessionId = sessionId("s1")): Event {
  return {
    seq: seq as never,
    session,
    at: 0 as never,
    body: { journal: { type: "todo_updated", call: "toolu_todo" as ToolCallId, todos } },
  };
}

function todoItem(content: string, status: TodoItem["status"]): TodoItem {
  return { content, status };
}

/** `readyState()` with a REAL mode (that fixture's own `summary` defaults `mode` to `null`, the
 * "not loaded" shape Ruling P7 gives a bare `session/list` row) -- most `set_mode`/fold tests
 * need one loaded to toggle or advance against. */
function readyStateWithMode(mode: PermissionMode): AppState {
  return { ...readyState(), mode };
}

/** `JournalEvent::PermissionModeChanged` (permission-modes-plan.md Task 9, permission-modes.md
 * §5.3/§6.3): mirrors `todoUpdatedEvent`'s own shape immediately above. */
function permissionModeChangedEvent(seq: number, from: PermissionMode, to: PermissionMode, pending: boolean, session: SessionId = sessionId("s1")): Event {
  return {
    seq: seq as never,
    session,
    at: 0 as never,
    body: { journal: { type: "permission_mode_changed", from, to, pending } },
  };
}

describe("AppState.todos -- the store's own selector (todo-plan.md Task 7, docs/design/todo.md §6.2)", () => {
  it("is null before any todo_updated has ever arrived", () => {
    expect(readyState().todos).toBeNull();
  });

  it("holds the newest list, not the first, after several todo_updated events land in order", () => {
    const first = [todoItem("a", "pending")];
    const second = [todoItem("a", "completed"), todoItem("b", "pending")];
    const third = [todoItem("a", "completed"), todoItem("b", "completed")];

    let state = readyState();
    [state] = update(state, { type: "stream_event", event: todoUpdatedEvent(1, first) });
    [state] = update(state, { type: "stream_event", event: todoUpdatedEvent(2, second) });
    [state] = update(state, { type: "stream_event", event: todoUpdatedEvent(3, third) });

    expect(state.todos).toEqual(third);
    expect(state.todos).not.toEqual(first);
  });

  it("a todo_updated for a session other than the one on screen (a stray fan-out frame) does not leak in", () => {
    const state = readyState();
    const foreign = todoUpdatedEvent(1, [todoItem("someone else's item", "pending")], sessionId("s2"));

    const [next] = update(state, { type: "stream_event", event: foreign });

    expect(next.todos).toBeNull();
  });

  it("a same-session todo_updated after a foreign one still lands -- the guard is per-event, not sticky", () => {
    const state = readyState();
    const foreign = todoUpdatedEvent(1, [todoItem("someone else's item", "pending")], sessionId("s2"));
    const own = [todoItem("my item", "pending")];

    let next: AppState;
    [next] = update(state, { type: "stream_event", event: foreign });
    [next] = update(next, { type: "stream_event", event: todoUpdatedEvent(2, own) });

    expect(next.todos).toEqual(own);
  });
});

describe("isNoProvider (app.rs:1390-1395's narrow predicate, ported)", () => {
  it("matches Storage errors whose detail contains 'no provider'", () => {
    expect(isNoProvider(storageError("no provider configured"))).toBe(true);
  });

  it("does NOT match a Storage error with a different detail (test 7's first negative)", () => {
    expect(isNoProvider(storageError("disk full"))).toBe(false);
  });

  it("does NOT match a non-Storage ErrorData shape carrying the same words", () => {
    const error: RpcError = { code: -1, message: "no provider", data: { kind: "subscription", session: sessionId("s1") } };
    expect(isNoProvider(error)).toBe(false);
  });

  it("does NOT match a plain error with no data at all", () => {
    expect(isNoProvider({ code: -1, message: "no provider configured", data: null })).toBe(false);
  });
});

describe("the no-provider notice (spec §8.1, Task 15 test 6)", () => {
  it("turn/submit's own no-provider error renders the friendly notice and NOT a plain error", () => {
    const running = { ...readyState(), turn: "running" as const };
    running.chat.pushPendingEcho("hi");
    const [state] = update(running, {
      type: "rpc_reply",
      outcome: { ok: false, error: storageError("no provider configured") },
    });
    expect(state.chat.items()).toEqual([
      { kind: "user", text: "hi", echo: "failed", images: [] },
      {
        kind: "notice",
        text:
          "no model provider is configured, so this turn could not start — the session and its " +
          "history are still here. Run Ollama locally, set ANTHROPIC_API_KEY or OPENAI_API_KEY, " +
          "or write a hephaestus.toml, then try again.",
      },
    ]);
    // The notice names all three routes.
    const text = (state.chat.items()[1] as { text: string }).text;
    for (const route of ["Ollama", "ANTHROPIC_API_KEY", "OPENAI_API_KEY", "hephaestus.toml"]) {
      expect(text).toContain(route);
    }
    // The app returns to a usable composer: the session is untouched, still `ready`.
    expect(state.entry.kind).toBe("ready");
    expect(state.turn).toBe("idle");
  });

  it("test 7: a storage-class error on turn/submit whose detail does not say 'no provider' takes the generic rendering", () => {
    const running = { ...readyState(), turn: "running" as const };
    const [state] = update(running, { type: "rpc_reply", outcome: { ok: false, error: storageError("disk full") } });
    expect(state.chat.items()).toEqual([{ kind: "error", error: storageError("disk full") }]);
  });

  it("test 7: a storage-class 'no provider' error on a method OTHER than turn/submit still takes the generic rendering", () => {
    // The predicate is applied ONLY at the turn/submit reply site (`rpc_reply`'s `turn ===
    // "running"` branch) -- a chain step (session/create etc.) failing with the exact same
    // shape renders through `advanceIntent`'s own generic error path instead.
    const chaining = { ...readyState(), pendingIntent: { kind: "awaiting_create" as const, isModelSwitch: false } };
    const [state] = update(chaining, { type: "rpc_reply", outcome: { ok: false, error: storageError("no provider configured") } });
    expect(state.chat.items()).toEqual([{ kind: "error", error: storageError("no provider configured") }]);
  });
});

describe("crash-repair notice (spec §8.3, Task 15 test 8)", () => {
  it("a SessionResumed with repairs renders exactly ONE notice, not one per repair", () => {
    const target = sessionId("s2");
    const awaitingResume = switchSessionInto(readyState(), target);
    const [state] = update(awaitingResume, {
      type: "rpc_reply",
      outcome: {
        ok: true,
        value: {
          type: "session_resumed",
          summary: summary({ id: target }),
          repaired: [
            { repair: "synthetic_result", call: "c1" as ToolCallId, seq: 0 as never },
            { repair: "undispatched_call", call: "c2" as ToolCallId, skip_seq: 1 as never, result_seq: 2 as never },
            { repair: "turn_interrupted", turn: 0 as never, seq: 3 as never },
          ],
        },
      },
    });
    const notices = state.chat.items().filter((i) => i.kind === "notice");
    expect(notices).toHaveLength(1);
    expect((notices[0] as { text: string }).text).toContain("3 repairs");
  });
});

/** Drives `state` through BOTH legs of a `switch_session` that precede the resume's own reply
 * (the unsubscribe, then its `unsubscribed` answer), landing on `pendingIntent: "awaiting_resume"`
 * -- so a test can hand the THIRD leg's own reply (`session_resumed`) to `update` directly,
 * without re-deriving the intermediate `pendingIntent` shapes by hand at every call site. */
function switchSessionInto(state: AppState, target: SessionId): AppState {
  const [afterUnsub] = update(state, { type: "switch_session", target });
  const [afterUnsubReply] = update(afterUnsub, {
    type: "rpc_reply",
    outcome: { ok: true, value: { type: "unsubscribed", session: sessionId("s1") } },
  });
  return afterUnsubReply;
}

describe("switch_session (spec §6.2, the three-request chain)", () => {
  it("emits stream/unsubscribe -> session/resume -> stream/subscribe, sequential, nothing pipelined", () => {
    const target = sessionId("s2");
    let state = readyState();

    const [afterUnsub, unsubEffects] = update(state, { type: "switch_session", target });
    expect(unsubEffects).toEqual([{ type: "send_request", body: { method: "stream/unsubscribe", params: { session: sessionId("s1") } } }]);
    state = afterUnsub;

    const [afterResume, resumeEffects] = update(state, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "unsubscribed", session: sessionId("s1") } },
    });
    expect(resumeEffects).toEqual([{ type: "send_request", body: { method: "session/resume", params: { session: target } } }]);
    state = afterResume;

    const [afterSubscribe, subscribeEffects] = update(state, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "session_resumed", summary: summary({ id: target }), repaired: [] } },
    });
    expect(subscribeEffects).toEqual([
      { type: "send_request", body: { method: "stream/subscribe", params: { session: target, from_seq: 0 } } },
    ]);
    expect(afterSubscribe.entry).toEqual({ kind: "ready", models: [], summary: summary({ id: target }) });
    state = afterSubscribe;

    const [afterDone, doneEffects] = update(state, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "subscribed", session: target, from_seq: 0 as never } },
    });
    expect(doneEffects).toEqual([]);
    expect(afterDone.pendingIntent).toBeNull();
  });

  it("switching to the session already on screen is a quiet no-op", () => {
    const [state, effects] = update(readyState(), { type: "switch_session", target: sessionId("s1") });
    expect(effects).toEqual([]);
    expect(state.entry).toEqual(readyState().entry);
  });

  it("test 10: switching sessions resets chat/turn/queue/tokens but the reducer never touches a composer field (there is none — the draft lives in ui/Composer.tsx's own React state, untouched by any AppState transition)", () => {
    const before = readyState();
    before.chat.push({ kind: "notice", text: "old session's own history" });
    const dirtied: AppState = {
      ...before,
      queuedSubmit: "leftover",
      tokens: { input: 5, output: 5 },
      // ui-product-pass.md's heat gauge: a stale latest-sample must not follow the human into
      // the new session either -- same reasoning as `tokens` immediately above.
      latestTokens: { input: 5, output: 5, cache_read: 0, cache_write: 0 },
      lastTurnEndReason: "error",
      // todo-plan.md Task 7: a stale plan from the session being left must not follow the human
      // into the new one -- the same reasoning `tokens`/`lastTurnEndReason` are reset for here.
      todos: [{ content: "old session's own plan item", status: "pending" }],
    };
    const [afterUnsub] = update(dirtied, { type: "switch_session", target: sessionId("s2") });
    const [afterUnsubReply] = update(afterUnsub, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "unsubscribed", session: sessionId("s1") } },
    });
    const [afterResume] = update(afterUnsubReply, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "session_resumed", summary: summary({ id: sessionId("s2") }), repaired: [] } },
    });
    expect(afterResume.chat.items()).toEqual([]);
    expect(afterResume.queuedSubmit).toBeNull();
    expect(afterResume.tokens).toBeNull();
    expect(afterResume.latestTokens).toBeNull();
    expect(afterResume.lastTurnEndReason).toBeNull();
    expect(afterResume.todos).toBeNull();
    // `AppState` has no composer field at all -- grep-proof: the type itself has nothing named
    // "composer"/"draft", so there is nothing this transition COULD have cleared.
    expect(Object.keys(afterResume)).not.toContain("composer");
  });

  it("a request already in flight refuses a switch with a notice, per Global Constraint 7", () => {
    const busy = { ...readyState(), turn: "running" as const };
    const [state, effects] = update(busy, { type: "switch_session", target: sessionId("s2") });
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toBeNull();
    expect(state.chat.items().some((i) => i.kind === "notice" && i.text.includes("already in flight"))).toBe(true);
  });
});

// observability-plan.md Task 5: `state.trace` mirrors `state.chat`'s own lifecycle exactly --
// folded from the same `stream_event`, reset on a session switch, preserved across a reconnect.
describe("trace projection (observability-plan.md Task 5, observability.md §4.1)", () => {
  function userMessageEvent(seqNum: number): Event {
    return {
      seq: seqNum as never,
      session: sessionId("s1"),
      at: 0 as never,
      body: {
        surface: { type: "user_message", step: { turn: 1 as never, step: 0 }, slot: 0, origin: "human", content: [{ type: "text", text: "hi" }] },
      },
    };
  }

  it("a stream_event applies to both the chat and trace projections, and bumps appliedCount exactly once", () => {
    const [state] = update(initialState(), { type: "stream_event", event: userMessageEvent(1) });
    expect(state.chat.items().length).toBe(1);
    expect(state.trace.rows().length).toBe(1);
    expect(state.appliedCount).toBe(1);
  });

  it("switching sessions resets trace, mirroring the same pairing chat is already tested for (test 10 above)", () => {
    const before = readyState();
    before.trace.pushEvent(userMessageEvent(1));
    expect(before.trace.rows().length).toBe(1);

    const [afterUnsub] = update(before, { type: "switch_session", target: sessionId("s2") });
    const [afterUnsubReply] = update(afterUnsub, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "unsubscribed", session: sessionId("s1") } },
    });
    const [afterResume] = update(afterUnsubReply, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "session_resumed", summary: summary({ id: sessionId("s2") }), repaired: [] } },
    });
    expect(afterResume.trace.rows()).toEqual([]);
  });

  it("a reconnect (reattach) preserves the trace -- unlike a switch, it never resets it", () => {
    const seenUpTo = { ...readyState(), seqHigh: 5 };
    seenUpTo.trace.pushEvent(userMessageEvent(1));

    const [afterConnected] = update(seenUpTo, { type: "connected", connected: connected() });
    const [afterResume] = update(afterConnected, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "session_resumed", summary: summary(), repaired: [] } },
    });
    expect(afterResume.trace.rows().length).toBe(1);
  });
});

describe("close_session (spec §6.2: keeps the list open and refreshes it)", () => {
  it("session/close then session/list, and the sidebar's own list updates from the reply", () => {
    let state = readyState();
    const [afterClose, closeEffects] = update(state, { type: "close_session", target: sessionId("s2") });
    expect(closeEffects).toEqual([
      { type: "send_request", body: { method: "session/close", params: { session: sessionId("s2"), reason: "closed" } } },
    ]);
    state = afterClose;

    const [afterClosedReply, listEffects] = update(state, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "session_closed", session: sessionId("s2") } },
    });
    expect(listEffects).toEqual([
      { type: "send_request", body: { method: "session/list", params: { limit: 50, cwd: null, hidden: "exclude" } } },
    ]);
    state = afterClosedReply;

    const rows = [summary({ id: sessionId("s2"), closed: true, updated_at: 5 as never }), summary({ id: sessionId("s1"), updated_at: 10 as never })];
    const [afterList] = update(state, { type: "rpc_reply", outcome: { ok: true, value: { type: "sessions", sessions: rows } } });
    // Sorted: open first (newest by updated_at), closed after.
    expect(afterList.sessions.map((s) => s.id)).toEqual([sessionId("s1"), sessionId("s2")]);
    expect(afterList.pendingIntent).toBeNull();
    // Closing does not navigate away: the active session's own entry is untouched.
    expect(afterList.entry).toEqual(readyState().entry);
  });
});

describe("delete_session (gui.md §8 item 8's UI half, landed 2026-09-19)", () => {
  it("session/delete, and a non-active row disappears from the reply alone -- no list refresh needed", () => {
    let state = readyState();
    state = { ...state, sessions: [state.entry.kind === "ready" ? state.entry.summary : summary(), summary({ id: sessionId("s2") })] };
    const [afterDelete, effects] = update(state, { type: "delete_session", target: sessionId("s2") });
    expect(effects).toEqual([{ type: "send_request", body: { method: "session/delete", params: { session: sessionId("s2") } } }]);
    expect(afterDelete.pendingIntent).toEqual({ kind: "awaiting_delete", target: sessionId("s2") });

    const [afterReply] = update(afterDelete, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "session_deleted", session: sessionId("s2"), seq: 3 as never } },
    });
    expect(afterReply.sessions.map((s) => s.id)).toEqual([sessionId("s1")]);
    expect(afterReply.pendingIntent).toBeNull();
    // Not the active session: no navigation, entry untouched (the same stance close_session takes).
    expect(afterReply.entry).toEqual(state.entry);
  });

  it("refuses (never queues) while the ordinary slot is already busy", () => {
    const state: AppState = { ...readyState(), pendingIntent: { kind: "awaiting_close" } };
    const [afterDelete, effects] = update(state, { type: "delete_session", target: sessionId("s2") });
    expect(effects).toEqual([]);
    expect(afterDelete.pendingIntent).toEqual({ kind: "awaiting_close" });
  });

  it("deleting the ACTIVE session, with another visible session left, switches to it -- unsubscribe first, so nothing is left dangling", () => {
    let state = readyState(); // active session is s1
    const other = summary({ id: sessionId("s2"), updated_at: 5 as never });
    state = { ...state, sessions: [state.entry.kind === "ready" ? state.entry.summary : summary(), other] };
    const [afterDelete] = update(state, { type: "delete_session", target: sessionId("s1") });

    const [afterReply, effects] = update(afterDelete, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "session_deleted", session: sessionId("s1"), seq: 1 as never } },
    });
    // The switch-away chain's own first step, exactly like a sidebar row click: unsubscribe from
    // the deleted session before doing anything else (`startChain`) -- no dangling subscription.
    expect(effects).toEqual([{ type: "send_request", body: { method: "stream/unsubscribe", params: { session: sessionId("s1") } } }]);
    expect(afterReply.pendingIntent).toEqual({ kind: "awaiting_unsubscribe_for_resume", target: sessionId("s2") });
    expect(afterReply.sessions.map((s) => s.id)).toEqual([sessionId("s2")]);

    const [afterUnsub, resumeEffects] = update(afterReply, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "unsubscribed", session: sessionId("s1") } },
    });
    expect(resumeEffects).toEqual([{ type: "send_request", body: { method: "session/resume", params: { session: sessionId("s2") } } }]);
    expect(afterUnsub.pendingIntent).toEqual({ kind: "awaiting_resume", fromSeq: 0 });
  });

  it("deleting the ACTIVE session with nothing else visible falls back to the same fresh-session chain '+ New session' uses", () => {
    let state = readyState(); // active session is s1, the only one
    state = { ...state, sessions: [state.entry.kind === "ready" ? state.entry.summary : summary()] };
    const [afterDelete] = update(state, { type: "delete_session", target: sessionId("s1") });

    const [afterReply, effects] = update(afterDelete, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "session_deleted", session: sessionId("s1"), seq: 1 as never } },
    });
    expect(effects).toEqual([{ type: "send_request", body: { method: "stream/unsubscribe", params: { session: sessionId("s1") } } }]);
    // `readyState()`'s own roster is empty, so `defaultModel` falls back to its documented ""
    // (`app.rs`'s "unreachable in practice" case, `defaultModel`'s own doc) -- what matters here
    // is the CHAIN shape, not the model name a real roster would supply.
    expect(afterReply.pendingIntent).toEqual({ kind: "awaiting_unsubscribe_for_create", model: "", isModelSwitch: false });
    expect(afterReply.sessions).toEqual([]);
  });

  it("a session/delete for a closed row works exactly the same -- delete is not close-only (Sidebar.tsx's own row control)", () => {
    let state = readyState();
    const closedOther = summary({ id: sessionId("s2"), closed: true });
    state = { ...state, sessions: [state.entry.kind === "ready" ? state.entry.summary : summary(), closedOther] };
    const [, effects] = update(state, { type: "delete_session", target: sessionId("s2") });
    expect(effects).toEqual([{ type: "send_request", body: { method: "session/delete", params: { session: sessionId("s2") } } }]);
  });
});

describe("toggle_hidden_sessions (gui.md §8 item 8's UI half: the sidebar footer's \"show hidden\" toggle)", () => {
  it("flips exclude -> include and re-issues session/list with the new filter, reusing the awaiting_refresh_sessions reply step", () => {
    const state = readyState();
    expect(state.sessionListFilter).toBe("exclude");
    const [afterToggle, effects] = update(state, { type: "toggle_hidden_sessions" });
    expect(effects).toEqual([{ type: "send_request", body: { method: "session/list", params: { limit: 50, cwd: null, hidden: "include" } } }]);
    expect(afterToggle.sessionListFilter).toBe("include");
    expect(afterToggle.pendingIntent).toEqual({ kind: "awaiting_refresh_sessions" });

    const rows = [summary({ id: sessionId("s1") }), summary({ id: sessionId("s2"), hidden: true })];
    const [afterList] = update(afterToggle, { type: "rpc_reply", outcome: { ok: true, value: { type: "sessions", sessions: rows } } });
    expect(afterList.sessions.map((s) => s.id)).toEqual([sessionId("s1"), sessionId("s2")]);
    expect(afterList.pendingIntent).toBeNull();
  });

  it("flips back include -> exclude on a second toggle", () => {
    const state: AppState = { ...readyState(), sessionListFilter: "include" };
    const [afterToggle, effects] = update(state, { type: "toggle_hidden_sessions" });
    expect(effects).toEqual([{ type: "send_request", body: { method: "session/list", params: { limit: 50, cwd: null, hidden: "exclude" } } }]);
    expect(afterToggle.sessionListFilter).toBe("exclude");
  });

  it("a later close/delete refresh carries the toggled filter forward, not a hardcoded exclude", () => {
    let state: AppState = { ...readyState(), sessionListFilter: "include" };
    state = { ...state, sessions: [state.entry.kind === "ready" ? state.entry.summary : summary(), summary({ id: sessionId("s2") })] };
    const [, effects] = update(state, { type: "close_session", target: sessionId("s2") });
    const [, listEffects] = update({ ...state, pendingIntent: { kind: "awaiting_close" } }, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "session_closed", session: sessionId("s2") } },
    });
    expect(effects).toEqual([{ type: "send_request", body: { method: "session/close", params: { session: sessionId("s2"), reason: "closed" } } }]);
    expect(listEffects).toEqual([{ type: "send_request", body: { method: "session/list", params: { limit: 50, cwd: null, hidden: "include" } } }]);
  });
});

// 2026-09-21, the Playwright triage of run 2 (`web/tests/e2e/subagent.spec.ts:82`): a `task` call
// creates a child session MID-TURN, so it appears in no `session/list` this client has ever made
// and `rosterRowFromEvent` cannot invent it (it only advances rows that already exist). The
// background refresh that used to supply it was deleted the same morning; this human-driven
// re-list is what replaces it. See the `reveal_child_sessions` `AppEvent` doc for the argument.
describe("reveal_child_sessions (the sidebar's \"show children\" toggle, turning ON)", () => {
  it("re-issues session/list with the CURRENT filter -- never flipping it -- and takes the awaiting_refresh_sessions reply step", () => {
    const state = readyState();
    expect(state.sessionListFilter).toBe("exclude");
    const [after, effects] = update(state, { type: "reveal_child_sessions" });
    expect(effects).toEqual([{ type: "send_request", body: { method: "session/list", params: { limit: 50, cwd: null, hidden: "exclude" } } }]);
    // The filter is UNTOUCHED: a child row is missing because it was created after the last
    // list, not because `hidden` filtered it out.
    expect(after.sessionListFilter).toBe("exclude");
    expect(after.pendingIntent).toEqual({ kind: "awaiting_refresh_sessions" });

    const child = summary({ id: sessionId("c1"), parent: { session: sessionId("s1"), at: 0 as never } });
    const [afterList] = update(after, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "sessions", sessions: [summary({ id: sessionId("s1") }), child] } },
    });
    expect(afterList.sessions.map((s) => s.id)).toContain(sessionId("c1"));
    expect(afterList.pendingIntent).toBeNull();
  });

  it("carries a toggled hidden filter forward rather than resetting it to exclude", () => {
    const state: AppState = { ...readyState(), sessionListFilter: "include" };
    const [, effects] = update(state, { type: "reveal_child_sessions" });
    expect(effects).toEqual([{ type: "send_request", body: { method: "session/list", params: { limit: 50, cwd: null, hidden: "include" } } }]);
  });

  it("is refused with a notice while the ordinary slot is busy, never queued (Global Constraint 7)", () => {
    const state: AppState = { ...readyState(), turn: "running" };
    const [after, effects] = update(state, { type: "reveal_child_sessions" });
    expect(effects).toEqual([]);
    expect(after.pendingIntent).toBeNull();
    expect(state.chat.items().some((i) => i.kind === "notice" && i.text.includes("already in flight"))).toBe(true);
  });
});

describe("stream_event session_hidden (gui.md §8 item 8's UI half: the fan-out arm for a delete this client did not itself issue)", () => {
  function sessionHiddenEvent(session: SessionId, seq: number): Event {
    return { seq: seq as never, session, at: 0 as never, body: { journal: { type: "session_hidden" } } };
  }

  it("removes a non-active row from state.sessions, and pushes no chat item (a sidebar fact, not a transcript one)", () => {
    let state = readyState();
    state = { ...state, sessions: [state.entry.kind === "ready" ? state.entry.summary : summary(), summary({ id: sessionId("s2") })] };
    const chatBefore = state.chat.items().length;
    const [after] = update(state, { type: "stream_event", event: sessionHiddenEvent(sessionId("s2"), 0) });
    expect(after.sessions.map((s) => s.id)).toEqual([sessionId("s1")]);
    expect(after.chat.items().length).toBe(chatBefore);
    // Not the active session: no switch, no new pendingIntent.
    expect(after.entry).toEqual(state.entry);
    expect(after.pendingIntent).toBeNull();
  });

  it("hides (rather than removes) the row when the 'show hidden' toggle is on", () => {
    let state: AppState = { ...readyState(), sessionListFilter: "include" };
    state = { ...state, sessions: [state.entry.kind === "ready" ? state.entry.summary : summary(), summary({ id: sessionId("s2") })] };
    const [after] = update(state, { type: "stream_event", event: sessionHiddenEvent(sessionId("s2"), 0) });
    expect(after.sessions.map((s) => s.id)).toEqual([sessionId("s1"), sessionId("s2")]);
    expect(after.sessions.find((s) => s.id === sessionId("s2"))?.hidden).toBe(true);
  });

  it("the ACTIVE session being hidden out from under this client switches away, unsubscribing first", () => {
    let state = readyState(); // active session is s1
    const other = summary({ id: sessionId("s2"), updated_at: 5 as never });
    state = { ...state, sessions: [state.entry.kind === "ready" ? state.entry.summary : summary(), other] };
    const [after, effects] = update(state, { type: "stream_event", event: sessionHiddenEvent(sessionId("s1"), 0) });
    expect(effects.some((e) => e.type === "send_request" && e.body.method === "stream/unsubscribe")).toBe(true);
    expect(after.pendingIntent).toEqual({ kind: "awaiting_unsubscribe_for_resume", target: sessionId("s2") });
    expect(after.sessions.map((s) => s.id)).toEqual([sessionId("s2")]);
  });

  it("skips the switch-away (but still updates the list) when the ordinary slot is already busy -- honesty over freshness, self-heals on the next natural switch", () => {
    let state: AppState = { ...readyState(), pendingIntent: { kind: "awaiting_close" } };
    state = { ...state, sessions: [state.entry.kind === "ready" ? state.entry.summary : summary()] };
    const [after, effects] = update(state, { type: "stream_event", event: sessionHiddenEvent(sessionId("s1"), 0) });
    expect(after.sessions).toEqual([]);
    expect(after.pendingIntent).toEqual({ kind: "awaiting_close" });
    expect(effects.filter((e) => e.type === "send_request")).toEqual([]);
  });
});

describe("ctx-window-plan.md Tasks 1-3/4: context_window lands on state.entry.summary and state.sessions[i]", () => {
  it("session_created carries the configured context_window onto state.entry.summary", () => {
    // Routes through `advanceIntent`'s "awaiting_create" arm (the same arm the switch-model
    // chain below exercises) rather than `entry.ts`'s own bootstrap `advance`, which is what a
    // `session_created` reply hits when `pendingIntent` is null -- setting the intent directly
    // isolates the summary passthrough this test is actually about.
    const state: AppState = { ...readyState(), pendingIntent: { kind: "awaiting_create", isModelSwitch: false } };
    const created = summary({ id: sessionId("s3"), context_window: 1000 });
    const [afterCreated] = update(state, { type: "rpc_reply", outcome: { ok: true, value: { type: "session_created", summary: created } } });
    expect(afterCreated.entry.kind).toBe("ready");
    expect(afterCreated.entry.kind === "ready" && afterCreated.entry.summary.context_window).toBe(1000);
  });

  it("session_resumed carries the configured context_window onto state.entry.summary", () => {
    const target = sessionId("s2");
    const state: AppState = { ...readyState(), pendingIntent: { kind: "awaiting_resume", fromSeq: 0 as never } };
    const [afterResumed] = update(state, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "session_resumed", summary: summary({ id: target, context_window: 200_000 }), repaired: [] } },
    });
    expect(afterResumed.entry.kind).toBe("ready");
    expect(afterResumed.entry.kind === "ready" && afterResumed.entry.summary.context_window).toBe(200_000);
  });

  it("session/list carries the configured context_window per session, independently, including null", () => {
    const state = readyState();
    const rows = [
      summary({ id: sessionId("s1"), context_window: 1000 }),
      summary({ id: sessionId("s2"), context_window: null }),
    ];
    const [afterList] = update(state, { type: "rpc_reply", outcome: { ok: true, value: { type: "sessions", sessions: rows } } });
    expect(afterList.sessions.find((s) => s.id === sessionId("s1"))?.context_window).toBe(1000);
    expect(afterList.sessions.find((s) => s.id === sessionId("s2"))?.context_window).toBeNull();
  });
});

describe("/model switching (spec §6.4, Constraint 4's new-session chain)", () => {
  it("test 5: picking the ALREADY-active model is a local notice, no wire traffic", () => {
    const state = { ...readyState(), entry: { kind: "ready" as const, models: [model({ name: "default" })], summary: summary({ model: "default" }) } };
    const [next, effects] = update(state, { type: "switch_model", name: "default" });
    expect(effects).toEqual([]);
    expect(next.chat.items()).toEqual([{ kind: "notice", text: "already on default" }]);
    expect(next.pendingIntent).toBeNull();
  });

  it("test 5: a DIFFERENT model runs the three-request chain, and the new transcript carries the new-session notice", () => {
    const roster = [model({ name: "default", model_tag: "gpt-4o" }), model({ name: "local", model_tag: "llama3" })];
    let state: AppState = { ...readyState(), entry: { kind: "ready", models: roster, summary: summary({ model: "default" }) } };

    const [afterUnsub, unsubEffects] = update(state, { type: "switch_model", name: "local" });
    expect(unsubEffects).toEqual([{ type: "send_request", body: { method: "stream/unsubscribe", params: { session: sessionId("s1") } } }]);
    expect(afterUnsub.modelSwitch).toBe("local");
    state = afterUnsub;

    const [afterCreateReq, createEffects] = update(state, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "unsubscribed", session: sessionId("s1") } },
    });
    expect(createEffects).toEqual([
      { type: "send_request", body: { method: "session/create", params: { cwd: "/repo", model: "local", parent: null, forked_from: null } } },
    ]);
    state = afterCreateReq;

    const newSummary = summary({ id: sessionId("s3"), model: "local" });
    const [afterCreated] = update(state, { type: "rpc_reply", outcome: { ok: true, value: { type: "session_created", summary: newSummary } } });
    expect(afterCreated.entry).toEqual({ kind: "ready", models: roster, summary: newSummary });
    expect(afterCreated.modelSwitch).toBeNull();
    expect(afterCreated.chat.items()).toEqual([
      { kind: "notice", text: "switched to local — this is a new session (a session's model is fixed at creation)" },
    ]);
  });

  it("resolves by model_tag too, and an unknown name is an honest notice naming the roster", () => {
    const roster = [model({ name: "default", model_tag: "gpt-4o" })];
    const state: AppState = { ...readyState(), entry: { kind: "ready", models: roster, summary: summary({ model: "other" }) } };
    const [byTag] = update(state, { type: "switch_model", name: "gpt-4o" });
    expect(byTag.pendingIntent).not.toBeNull();

    const [unknown, effects] = update(state, { type: "switch_model", name: "nonexistent" });
    expect(effects).toEqual([]);
    expect(unknown.chat.items()).toEqual([{ kind: "notice", text: 'no such model "nonexistent" — roster is: default' }]);
  });
});

describe("/new and dropped/unknown commands", () => {
  it("new_session runs the roster-default model's chain", () => {
    const roster = [model({ name: "first" }), model({ name: "second" })];
    const state: AppState = { ...readyState(), entry: { kind: "ready", models: roster, summary: summary() } };
    const [, effects] = update(state, { type: "new_session" });
    expect(effects).toEqual([{ type: "send_request", body: { method: "stream/unsubscribe", params: { session: sessionId("s1") } } }]);
  });

  it("command_rejected pushes an honest notice naming the command", () => {
    const [state] = update(readyState(), { type: "command_rejected", text: "the `/export` command was dropped in this client" });
    expect(state.chat.items()).toEqual([{ kind: "notice", text: "the `/export` command was dropped in this client" }]);
  });
});

describe("token metrics (Task 15 test 9, app.rs:1002-1003/2585 ported)", () => {
  it("input += input + cache_read + cache_write; output += output; absent until the first sample; never rendered in chat", () => {
    let state = readyState();
    expect(state.tokens).toBeNull();

    [state] = update(state, { type: "stream_event", event: metricTokensEvent(1, { input: 10, output: 5, cache_read: 2, cache_write: 3 }) });
    expect(state.tokens).toEqual({ input: 15, output: 5 });

    [state] = update(state, { type: "stream_event", event: metricTokensEvent(2, { input: 1, output: 1, cache_read: 0, cache_write: 0 }) });
    expect(state.tokens).toEqual({ input: 16, output: 6 });

    // Never rendered in the transcript.
    expect(state.chat.items()).toEqual([]);
  });
});

describe("AppState.latestTokens -- the heat gauge's own selector (ui-product-pass.md, distinct from the tokens fold)", () => {
  it("is null before any tokens sample has ever arrived", () => {
    expect(readyState().latestTokens).toBeNull();
  });

  it("holds the NEWEST sample verbatim, not a fold -- unlike `tokens`, a second sample REPLACES the first rather than adding to it", () => {
    let state = readyState();
    [state] = update(state, { type: "stream_event", event: metricTokensEvent(1, { input: 10, output: 5, cache_read: 2, cache_write: 3 }) });
    expect(state.latestTokens).toEqual({ input: 10, output: 5, cache_read: 2, cache_write: 3 });

    [state] = update(state, { type: "stream_event", event: metricTokensEvent(2, { input: 1, output: 1, cache_read: 0, cache_write: 0 }) });
    expect(state.latestTokens).toEqual({ input: 1, output: 1, cache_read: 0, cache_write: 0 });
    // The fold, by contrast, keeps accumulating -- the two fields answer different questions.
    expect(state.tokens).toEqual({ input: 16, output: 6 });
  });

  it("a tokens sample for a session other than the one on screen (a stray fan-out frame) does not leak in -- unlike `tokens`, which folds any session's sample", () => {
    const state = readyState();
    const foreign: Event = {
      seq: 1 as never,
      session: sessionId("s2"),
      at: 0 as never,
      body: { journal: { type: "metric", sample: { metric: "tokens", model: "m", input: 99, output: 99, cache_read: 99, cache_write: 99 } } },
    };

    const [next] = update(state, { type: "stream_event", event: foreign });

    expect(next.latestTokens).toBeNull();
    // The fold has no such guard (a recorded, pre-existing gap, out of this field's scope): a
    // foreign sample still folds into `tokens` today.
    expect(next.tokens).toEqual({ input: 99 + 99 + 99, output: 99 });
  });

  it("a same-session sample after a foreign one still lands -- the guard is per-event, not sticky", () => {
    const state = readyState();
    const foreign: Event = {
      seq: 1 as never,
      session: sessionId("s2"),
      at: 0 as never,
      body: { journal: { type: "metric", sample: { metric: "tokens", model: "m", input: 99, output: 99, cache_read: 99, cache_write: 99 } } },
    };
    const [afterForeign] = update(state, { type: "stream_event", event: foreign });

    const [afterOwn] = update(afterForeign, { type: "stream_event", event: metricTokensEvent(2, { input: 4, output: 2, cache_read: 1, cache_write: 0 }) });

    expect(afterOwn.latestTokens).toEqual({ input: 4, output: 2, cache_read: 1, cache_write: 0 });
  });
});

describe("sessionStatus (spec §6.2, t3code's resolution order verbatim)", () => {
  const base = readyState();

  function withApproval(): AppState {
    return { ...base, approvals: [{ approval: 0 as never, session: sessionId("s1"), prompt: approvalPrompt() }] };
  }
  function withFailedEcho(): AppState {
    const s = readyState();
    s.chat.pushPendingEcho("x");
    s.chat.failOldestPendingEcho();
    return s;
  }
  function withUnansweredNotice(): AppState {
    return { ...base, entry: { kind: "no_provider" } };
  }
  function working(): AppState {
    return { ...base, turn: "running" as const };
  }
  function bystanderWorking(): AppState {
    return { ...base, turnBySession: new Map([[sessionId("s1"), { running: true, since: null, liveDetachedChildren: 0 }]]) };
  }
  // concurrent-turns-plan.md Task 10 (concurrent-turns.md §9.1 item 2): the active session's own
  // turn is NOT running, but it has a still-open detached child (`ChildDetached` seen, no
  // `ChildSettled` yet) -- t3code's restored sixth state.
  function monitoring(): AppState {
    return { ...base, turnBySession: new Map([[sessionId("s1"), { running: false, since: null, liveDetachedChildren: 1 }]]) };
  }
  function failedTurn(): AppState {
    return { ...base, lastTurnEndReason: "error" };
  }
  function failedRequest(): AppState {
    return { ...base, lastRequestFailed: true };
  }
  function ready(): AppState {
    return base;
  }

  function withQuestion(session = "s1"): AppState {
    return { ...base, questions: [{ question: 3 as QuestionId, session: sessionId(session), questions: [questionPrompt()], sending: false, error: null }] };
  }

  const cases: readonly [string, AppState, SessionStatus][] = [
    ["approval alone", withApproval(), "approval"],
    // The ask_user spec (2026-10-06): a pending question is the same "needs you" fact an approval
    // is -- it takes the same slot in the order, so the card, the chip and `data-session-status`
    // all read it the way they read an approval.
    ["a pending question for the active session -> approval", withQuestion(), "approval"],
    ["a question outranks working", { ...working(), questions: withQuestion().questions }, "approval"],
    ["a question outranks failed", { ...failedTurn(), questions: withQuestion().questions }, "approval"],
    ["a question outranks input", { ...withFailedEcho(), questions: withQuestion().questions }, "approval"],
    ["a question for ANOTHER session does not touch this one", withQuestion("s2"), "ready"],
    ["approval outranks working", { ...working(), approvals: withApproval().approvals }, "approval"],
    ["approval outranks failed", { ...failedTurn(), approvals: withApproval().approvals }, "approval"],
    ["failed echo alone -> input", withFailedEcho(), "input"],
    ["unanswered notice alone -> input", withUnansweredNotice(), "input"],
    // web-client.md §6.2's own definition is "IDLE with a failed echo" -- `idle` is part of
    // `input`'s own truth condition, not merely a resolution-order tiebreak against `working`.
    // A failed echo while ANOTHER client's turn is running is therefore `working`, not `input`:
    // the session genuinely is not idle, even though THIS client's own last send failed.
    ["working outranks a failed echo when the session is NOT idle (a bystander's turn running elsewhere)", { ...bystanderWorking(), chat: withFailedEcho().chat }, "working"],
    ["input outranks failed", { ...failedTurn(), chat: withFailedEcho().chat }, "input"],
    ["working alone (own slot)", working(), "working"],
    ["working alone (bystander, event-sourced)", bystanderWorking(), "working"],
    ["working outranks a stale failed reason", { ...working(), lastTurnEndReason: "error" }, "working"],
    ["a voluntary Stop leaves the session ready", { ...base, lastTurnEndReason: "aborted" }, "ready"],
    ["an aborted provider request with a terminal error still failed", { ...base, lastTurnEndReason: "aborted", lastRequestFailed: true }, "failed"],
    ["failed: the last turn ended in an error", failedTurn(), "failed"],
    ["failed: the last request errored", failedRequest(), "failed"],
    // Task 10's own two new cases: `monitoring` slots below `working` and above `ready`, and a
    // FAILED session outranks lingering background liveness (t3code's own `:486-487` comment,
    // restated in web-client.md §6.2).
    ["monitoring: idle, only activity is a still-open detached child", monitoring(), "monitoring"],
    ["failed outranks monitoring", { ...failedTurn(), turnBySession: monitoring().turnBySession }, "failed"],
    ["ready: nothing pending, idle, last turn completed", ready(), "ready"],
  ];

  for (const [label, state, expected] of cases) {
    it(`${label} -> ${expected}`, () => {
      expect(sessionStatus(state)).toBe(expected);
    });
  }
});

// =========================================================================================
// concurrent-turns-plan.md Task 10: per-session turn state, the sixth sidebar status.
// =========================================================================================

describe("turnBySession / sessionStatusFor (Task 10, concurrent-turns.md §9.1 items 1-2): N sessions can each have a live turn", () => {
  it("two DIFFERENT sessions both read running at once -- turnIsRunningFor and sessionStatusFor agree, per session, independently", () => {
    const s1 = sessionId("s1");
    const s2 = sessionId("s2");
    const state: AppState = {
      ...readyState(),
      turnBySession: new Map([
        [s1, { running: true, since: 100, liveDetachedChildren: 0 }],
        [s2, { running: true, since: 200, liveDetachedChildren: 0 }],
      ]),
    };
    expect(turnIsRunningFor(state, s1)).toBe(true);
    expect(turnIsRunningFor(state, s2)).toBe(true);
    expect(sessionStatusFor(state, s1)).toBe("working");
    expect(sessionStatusFor(state, s2)).toBe("working");
  });

  it("a sidebar row for a NON-active session with a live turn resolves to working", () => {
    const active = sessionId("s1"); // readyState()'s own active session.
    const other = sessionId("s2");
    const state: AppState = { ...readyState(), turnBySession: new Map([[other, { running: true, since: 100, liveDetachedChildren: 0 }]]) };
    // The active session itself is idle -- only the OTHER row is live.
    expect(sessionStatusFor(state, active)).toBeNull();
    expect(sessionStatusFor(state, other)).toBe("working");
  });

  it("a session whose only activity is a still-open detached child resolves to monitoring, active or not", () => {
    const active = sessionId("s1");
    const other = sessionId("s2");
    const state: AppState = {
      ...readyState(),
      turnBySession: new Map([
        [active, { running: false, since: null, liveDetachedChildren: 2 }],
        [other, { running: false, since: null, liveDetachedChildren: 1 }],
      ]),
    };
    expect(sessionStatus(state)).toBe("monitoring"); // the active session's own full vocabulary.
    expect(sessionStatusFor(state, other)).toBe("monitoring"); // the reduced any-session form.
  });

  it("a session neither running nor monitoring (or one this client has no data for at all) resolves to null -- no invented badge", () => {
    const state = readyState();
    expect(sessionStatusFor(state, sessionId("s1"))).toBeNull(); // known, idle, no live child.
    expect(sessionStatusFor(state, sessionId("never-subscribed"))).toBeNull(); // no map entry at all.
  });

  it("switching the active session does NOT clear the session just left's own turnBySession entry", () => {
    const s1 = sessionId("s1");
    const s2 = sessionId("s2");
    const started = update(readyState(), { type: "stream_event", event: turnStartedEvent(1, 555) })[0];
    expect(started.turnBySession.get(s1)?.running).toBe(true);

    // Drive the full switch chain: unsubscribe -> its reply -> session/resume's own reply, which
    // is what `installSessionForSwitch` runs from (`switchSessionInto`'s own doc covers the
    // first two legs; this test needs the third too, since Task 10's own claim is about what
    // `installSessionForSwitch` does to the map, not about the request sequence -- already
    // covered by the `switch_session` describe block above).
    const [afterUnsub] = update(started, { type: "switch_session", target: s2 });
    const [afterUnsubReply] = update(afterUnsub, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "unsubscribed", session: s1 } },
    });
    const [afterResumed] = update(afterUnsubReply, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "session_resumed", summary: summary({ id: s2 }), repaired: [] } },
    });

    expect(afterResumed.entry).toMatchObject({ kind: "ready", summary: { id: s2 } });
    // The session just left keeps its LAST KNOWN state -- never blanked by the switch.
    expect(afterResumed.turnBySession.get(s1)?.running).toBe(true);
    expect(afterResumed.turnBySession.get(s1)?.since).toBe(555);
    // The new active session has no entry yet (its own replay has not streamed anything back in
    // this test) -- honestly absent, not fabricated as `false`.
    expect(afterResumed.turnBySession.has(s2)).toBe(false);
    expect(sessionStatusFor(afterResumed, s2)).toBeNull();
  });

  it("ChildDetached increments and ChildSettled decrements the session's own liveDetachedChildren, floored at zero", () => {
    const detached = update(readyState(), {
      type: "stream_event",
      event: { seq: 1 as never, session: sessionId("s1"), at: 10 as never, body: { journal: { type: "child_detached", child: sessionId("child-1"), call: "c1" as never } } },
    })[0];
    expect(detached.turnBySession.get(sessionId("s1"))?.liveDetachedChildren).toBe(1);
    expect(sessionStatus(detached)).toBe("monitoring");

    const settled = update(detached, {
      type: "stream_event",
      event: { seq: 2 as never, session: sessionId("s1"), at: 20 as never, body: { journal: { type: "child_settled", child: sessionId("child-1"), outcome: "completed" } } },
    })[0];
    expect(settled.turnBySession.get(sessionId("s1"))?.liveDetachedChildren).toBe(0);
    expect(sessionStatus(settled)).toBe("ready");

    // A defensive floor, not an expected path (this file's own doc on the production site): a
    // stray ChildSettled with nothing outstanding must not go negative.
    const strayFloor = update(settled, {
      type: "stream_event",
      event: { seq: 3 as never, session: sessionId("s1"), at: 30 as never, body: { journal: { type: "child_settled", child: sessionId("child-2"), outcome: "aborted" } } },
    })[0];
    expect(strayFloor.turnBySession.get(sessionId("s1"))?.liveDetachedChildren).toBe(0);
  });

  it("the slot's two cases differ: a SECOND submit on the SAME session queues visibly and sends nothing, while a submit on a DIFFERENT session (no turn running there) is an ordinary send", () => {
    const s1 = sessionId("s1");
    const running = update(readyState(), { type: "stream_event", event: turnStartedEvent(1, 1) })[0];
    expect(turnIsRunningFor(running, s1)).toBe(true);

    // Case A: a second submit on the SAME (active) session -- queued, nothing sent.
    const [queued, queuedEffects] = update(running, { type: "submit_turn", text: "second line, same session" });
    expect(queuedEffects).toEqual([]);
    expect(queued.queuedSubmit).toBe("second line, same session");

    // Case B: switch to a DIFFERENT session with no turn running there -- an ordinary submit,
    // sent immediately, nothing queued. `s1`'s own `turnBySession` entry is untouched by the
    // switch (the test just above), so this is the "two submits on different sessions contend
    // for nothing" case spec §9.1 item 1 names.
    const s2 = sessionId("s2");
    const [afterUnsub] = update(running, { type: "switch_session", target: s2 });
    const [afterUnsubReply] = update(afterUnsub, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "unsubscribed", session: s1 } },
    });
    const [onS2] = update(afterUnsubReply, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "session_resumed", summary: summary({ id: s2 }), repaired: [] } },
    });
    expect(turnIsRunningFor(onS2, s2)).toBe(false);
    const [afterSubmit, submitEffects] = update(onS2, { type: "submit_turn", text: "different session, ordinary send" });
    expect(afterSubmit.queuedSubmit).toBeNull();
    expect(afterSubmit.turn).toBe("running");
    expect(submitEffects).toEqual([
      { type: "send_request", body: { method: "turn/submit", params: { session: s2, content: [{ type: "text", text: "different session, ordinary send" }], effort: null } } },
    ]);
    // `s1`'s own state is still exactly as it was -- the different-session submit contended for
    // nothing belonging to it.
    expect(turnIsRunningFor(afterSubmit, s1)).toBe(true);
  });
});

// =========================================================================================
// Task 16: reconnect and rehydration, end to end.
// =========================================================================================

describe("transport loss (spec §4.5): fails everything that can no longer complete, keeps everything typed, queues nothing", () => {
  it("test 1: fails the in-flight turn/submit as Disconnected (a notice, never a fabricated RpcError) and schedules no retry", () => {
    const running = { ...readyState(), turn: "running" as const };
    running.chat.pushPendingEcho("in flight");
    const [state, effects] = update(running, { type: "connection_status", status: { type: "reconnecting", attempt: 1, retryInSeconds: 3 } });
    expect(state.turn).toBe("idle");
    expect(effects).toEqual([]);
    expect(state.chat.items()).toEqual([
      { kind: "user", text: "in flight", echo: "failed", images: [] },
      { kind: "warning", text: expect.stringContaining("connection dropped") as unknown as string },
    ]);
  });

  it("test 2: fails ALL pending echoes, removes none", () => {
    const state = readyState();
    state.chat.pushPendingEcho("one");
    state.chat.pushPendingEcho("two");
    const [after] = update(state, { type: "connection_status", status: { type: "offline" } });
    expect(after.chat.items()).toEqual([
      { kind: "user", text: "one", echo: "failed", images: [] },
      { kind: "user", text: "two", echo: "failed", images: [] },
    ]);
  });

  it("test 5: the takeover closes with a notice", () => {
    const withApproval: AppState = {
      ...readyState(),
      approvals: [{ approval: 0 as never, session: sessionId("s1"), prompt: approvalPrompt() }],
    };
    const [after] = update(withApproval, { type: "connection_status", status: { type: "reconnecting", attempt: 1, retryInSeconds: 3 } });
    expect(after.approvals).toEqual([]);
    expect(after.chat.items().some((i) => i.kind === "warning" && i.text.includes("approval"))).toBe(true);
  });

  it("a mid-chain switch/close/model action also fails honestly rather than hanging forever", () => {
    const chaining = { ...readyState(), pendingIntent: { kind: "awaiting_resume" as const, fromSeq: 0 as never } };
    const [after] = update(chaining, { type: "connection_status", status: { type: "reconnecting", attempt: 1, retryInSeconds: 3 } });
    expect(after.pendingIntent).toBeNull();
    expect(after.chat.items().some((i) => i.kind === "warning")).toBe(true);
  });

  it("a plain connecting -> connecting (or any non-connected -> non-connected) tick is not treated as a loss", () => {
    const running = { ...readyState(), connection: { type: "reconnecting" as const, attempt: 1, retryInSeconds: 3 }, turn: "running" as const };
    running.chat.pushPendingEcho("still pending");
    const [after] = update(running, { type: "connection_status", status: { type: "reconnecting", attempt: 2, retryInSeconds: 4 } });
    expect(after.turn).toBe("running");
    expect(after.chat.items()).toEqual([{ kind: "user", text: "still pending", echo: "pending", images: [] }]);
  });

  it("test 3/4: the composer's contents are not part of AppState at all, so nothing here can touch them; a submit while disconnected is refused and NOTHING is queued", () => {
    const disconnected = { ...readyState(), connection: { type: "offline" as const } };
    const [afterSubmit, effects] = update(disconnected, { type: "submit_turn", text: "hello" });
    expect(effects).toEqual([]);
    expect(afterSubmit.queuedSubmit).toBeNull();
    expect(afterSubmit.chat.items().some((i) => i.kind === "notice" && i.text.includes("not connected"))).toBe(true);

    // Driving a reconnect afterwards observes zero sends for that refused line: reconnecting
    // never replays a queue that was never populated.
    const [reconnected] = update(afterSubmit, { type: "connected", connected: connected() });
    expect(reconnected.pendingIntent).toEqual({ kind: "awaiting_reattach_resume" });
  });
});

describe("reattachment (spec §4.5 item 5, §4.6): initialize (already done) -> session/resume -> stream/subscribe { from_seq: highestSeqSeen + 1 }", () => {
  it("test 6: the reattach sequence is exactly resume -> subscribe with from_seq = highestSeqSeen + 1", () => {
    const seenUpTo = { ...readyState(), seqHigh: 41 };
    const [afterConnected, resumeEffects] = update(seenUpTo, { type: "connected", connected: connected() });
    expect(resumeEffects).toEqual([{ type: "send_request", body: { method: "session/resume", params: { session: sessionId("s1") } } }]);
    expect(afterConnected.pendingIntent).toEqual({ kind: "awaiting_reattach_resume" });

    const [afterResume, subscribeEffects] = update(afterConnected, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "session_resumed", summary: summary(), repaired: [] } },
    });
    expect(subscribeEffects).toEqual([
      { type: "send_request", body: { method: "stream/subscribe", params: { session: sessionId("s1"), from_seq: 42 } } },
    ]);
    expect(afterResume.pendingIntent).toEqual({ kind: "awaiting_reattach_subscribe" });

    const [done, doneEffects] = update(afterResume, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "subscribed", session: sessionId("s1"), from_seq: 42 as never } },
    });
    expect(doneEffects).toEqual([]);
    expect(done.pendingIntent).toBeNull();
  });

  it("reattach preserves the transcript -- unlike a switch, it never resets chat/turn/tokens", () => {
    const seenUpTo = { ...readyState(), seqHigh: 5 };
    seenUpTo.chat.push({ kind: "notice", text: "kept across the drop" });
    const withTokens: AppState = {
      ...seenUpTo,
      tokens: { input: 3, output: 4 },
      latestTokens: { input: 3, output: 4, cache_read: 1, cache_write: 0 },
    };

    const [afterConnected] = update(withTokens, { type: "connected", connected: connected() });
    const [afterResume] = update(afterConnected, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "session_resumed", summary: summary(), repaired: [] } },
    });
    expect(afterResume.chat.items()).toEqual([{ kind: "notice", text: "kept across the drop" }]);
    expect(afterResume.tokens).toEqual({ input: 3, output: 4 });
    expect(afterResume.latestTokens).toEqual({ input: 3, output: 4, cache_read: 1, cache_write: 0 });
  });

  it("a reconnect whose entry never reached ready restarts the entry sequence instead of reattaching", () => {
    const midEntry: AppState = { ...initialState(), entry: { kind: "awaiting_sessions", models: [model()] } };
    const [after, effects] = update(midEntry, { type: "connected", connected: connected() });
    expect(effects).toEqual([{ type: "send_request", body: { method: "models/list", params: {} } }]);
    expect(after.entry).toEqual({ kind: "awaiting_models" });
  });
});

describe("Fix 2b: retry_entry -- the no-provider banner's 'Check again' button reuses the T16 reconnect-restart path", () => {
  it("from no_provider, restarts the entry sequence exactly like a reconnect that never reached ready", () => {
    const noProvider: AppState = { ...readyState(), entry: { kind: "no_provider" } };
    const [after, effects] = update(noProvider, { type: "retry_entry" });
    expect(effects).toEqual([{ type: "send_request", body: { method: "models/list", params: {} } }]);
    expect(after.entry).toEqual({ kind: "awaiting_models" });
    expect(after.pendingIntent).toBeNull();
  });

  it("is a no-op with no connected handshake to restart against", () => {
    const noHandshake: AppState = { ...initialState(), entry: { kind: "no_provider" } };
    expect(noHandshake.connected).toBeNull();
    const [after, effects] = update(noHandshake, { type: "retry_entry" });
    expect(effects).toEqual([]);
    expect(after.entry).toEqual({ kind: "no_provider" });
  });

  it("is a no-op once the entry sequence has already reached ready (honesty over convenience, Constraint 10)", () => {
    const [after, effects] = update(readyState(), { type: "retry_entry" });
    expect(effects).toEqual([]);
    expect(after.entry).toEqual(readyState().entry);
  });
});

describe("Global Constraint 7 extended to the sidebar/new/model chains: the entry sequence itself counts as slot-busy", () => {
  it("switch_session/new_session/close_session all refuse while the entry sequence is still in flight", () => {
    const midEntry: AppState = { ...initialState(), entry: { kind: "awaiting_sessions", models: [model()] } };
    const [afterSwitch, switchEffects] = update(midEntry, { type: "switch_session", target: sessionId("s9") });
    expect(switchEffects).toEqual([]);
    expect(afterSwitch.chat.items().some((i) => i.kind === "notice" && i.text.includes("already in flight"))).toBe(true);

    const [, closeEffects] = update(midEntry, { type: "close_session", target: sessionId("s9") });
    expect(closeEffects).toEqual([]);

    const [, newEffects] = update(midEntry, { type: "new_session" });
    expect(newEffects).toEqual([]);
  });
});

describe("the sidebar's own upsert: a brand-new session appears even before session/list ever mentions it", () => {
  it("the entry sequence's own session/create reply seeds state.sessions with the just-created session", () => {
    const [afterModels] = update(
      { ...initialState(), connected: connected(), entry: { kind: "awaiting_models" } },
      { type: "rpc_reply", outcome: { ok: true, value: { type: "models", models: [model()] } } },
    );
    expect(afterModels.entry.kind).toBe("awaiting_sessions");
    const [afterList] = update(afterModels, { type: "rpc_reply", outcome: { ok: true, value: { type: "sessions", sessions: [] } } });
    expect(afterList.sessions).toEqual([]);
    const created = summary({ id: sessionId("fresh") });
    const [afterCreate] = update(afterList, { type: "rpc_reply", outcome: { ok: true, value: { type: "session_created", summary: created } } });
    expect(afterCreate.sessions).toEqual([created]);
  });
});

// ---------------------------------------------------------------------------------------
// `AppState.mode`'s own SEED (permission-modes-plan.md Task 9, permission-modes.md §12.1's
// Ruling P13: "seeded from `SessionSummary.mode` on `SessionCreated`/`SessionResumed`") -- the
// fold's own advancement (`PermissionModeChanged`) is covered by a separate describe block
// below, mirroring the ctx-window-plan.md block immediately above this one (same shortcut
// pattern: set `pendingIntent` directly rather than replaying an entire switch/new chain).
// ---------------------------------------------------------------------------------------

describe("AppState.mode's own seed (permission-modes.md §12.1: SessionSummary.mode on create/resume)", () => {
  it("is null before any session's mode is known", () => {
    expect(initialState().mode).toBeNull();
  });

  it("the entry sequence's own cold-start session_created reply seeds state.mode", () => {
    const [afterModels] = update(
      { ...initialState(), connected: connected(), entry: { kind: "awaiting_models" } },
      { type: "rpc_reply", outcome: { ok: true, value: { type: "models", models: [model()] } } },
    );
    const [afterList] = update(afterModels, { type: "rpc_reply", outcome: { ok: true, value: { type: "sessions", sessions: [] } } });
    const created = summary({ id: sessionId("fresh"), mode: "plan" });
    const [afterCreate] = update(afterList, { type: "rpc_reply", outcome: { ok: true, value: { type: "session_created", summary: created } } });
    expect(afterCreate.mode).toBe("plan");
    expect(afterCreate.modePendingTo).toBeNull();
  });

  it("a switch/new/model chain's own session_created reply seeds state.mode (installSessionForSwitch)", () => {
    const state: AppState = { ...readyState(), pendingIntent: { kind: "awaiting_create", isModelSwitch: false } };
    const created = summary({ id: sessionId("s3"), mode: "plan" });
    const [afterCreated] = update(state, { type: "rpc_reply", outcome: { ok: true, value: { type: "session_created", summary: created } } });
    expect(afterCreated.mode).toBe("plan");
    expect(afterCreated.modePendingTo).toBeNull();
  });

  it("a switch/new/model chain's own session_resumed reply seeds state.mode too", () => {
    const target = sessionId("s2");
    const state: AppState = { ...readyState(), pendingIntent: { kind: "awaiting_resume", fromSeq: 0 as never } };
    const [afterResumed] = update(state, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "session_resumed", summary: summary({ id: target, mode: "plan" }), repaired: [] } },
    });
    expect(afterResumed.mode).toBe("plan");
    expect(afterResumed.modePendingTo).toBeNull();
  });

  it("a session switch RESETS a stale mode/modePendingTo from the session just left, exactly like todos/tokens", () => {
    const dirtied: AppState = { ...readyState(), mode: "plan", modePendingTo: "ask" };
    const state: AppState = { ...dirtied, pendingIntent: { kind: "awaiting_resume", fromSeq: 0 as never } };
    const [afterResumed] = update(state, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "session_resumed", summary: summary({ id: sessionId("s2"), mode: "ask" }), repaired: [] } },
    });
    expect(afterResumed.mode).toBe("ask");
    expect(afterResumed.modePendingTo).toBeNull();
  });
});

// ---------------------------------------------------------------------------------------
// Paste-to-attach and the `GET /blob/{hash}` accelerator's client half (gui.md §8 item 7,
// batch G2; widened from one staged image to an ordered LIST of up to `MAX_PENDING_ATTACHMENTS`
// by the 2026-09-19 multi-image batch -- see `AppState.pendingAttachments`'s own doc).
// ---------------------------------------------------------------------------------------

function hash(value: string): BlobHash {
  return value as BlobHash;
}

function readyStateWithBlobs(): AppState {
  return {
    ...readyState(),
    connected: connected({
      capabilities: { served: ["models", "sessions", "event_stream", "turn_execution", "blobs"], not_yet_served: [] },
    }),
  };
}

function pasteEvent(overrides: Partial<Extract<AppEvent, { type: "paste_image" }>> = {}): AppEvent {
  return {
    type: "paste_image",
    base64: "cGFzdGVk",
    decodedByteLength: 6,
    mime: "image/png",
    width: 4,
    height: 2,
    ...overrides,
  };
}

/** An already-`"uploading"` entry, for seeding `pendingAttachments` directly (mirroring
 * `pasteEvent`'s own role for `AppEvent`). */
function uploadingAttachment(localId: number, overrides: Partial<Extract<PendingAttachment, { status: "uploading" }>> = {}): PendingAttachment {
  return { localId, status: "uploading", base64: "cGFzdGVk", mime: "image/png", width: 4, height: 2, ...overrides };
}

/** An already-`"staged"` (confirmed) entry. */
function stagedAttachment(localId: number, overrides: Partial<ChatImage> = {}): PendingAttachment {
  return { localId, status: "staged", image: { hash: hash("h1"), mime: "image/png", width: 9, height: 9, ...overrides } };
}

describe("blobsServed", () => {
  it("is false with no handshake at all, and false when the capability is absent, true when present", () => {
    expect(blobsServed(null)).toBe(false);
    expect(blobsServed(connected())).toBe(false);
    expect(blobsServed(readyStateWithBlobs().connected)).toBe(true);
  });
});

describe("paste_image", () => {
  it("refuses a paste over MAX_BLOB_BYTES_CLIENT before touching the connection or capability at all", () => {
    // Deliberately built from a state with NO connection and NO capabilities at all -- the size
    // refusal must fire first, regardless of everything else (this reducer case's own doc).
    const [state, effects] = update(initialState(), pasteEvent({ decodedByteLength: MAX_BLOB_BYTES_CLIENT + 1 }));
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toBeNull();
    expect(state.pendingAttachments).toEqual([]);
    const notice = state.chat.items().find((i) => i.kind === "warning");
    expect(notice && "text" in notice ? notice.text : "").toContain(String(MAX_BLOB_BYTES_CLIENT));
    expect(notice && "text" in notice ? notice.text : "").toContain("crates/server/src/blob.rs");
  });

  it("accepts a paste at exactly MAX_BLOB_BYTES_CLIENT (the boundary is inclusive), staging one uploading entry at localId 0", () => {
    const [state, effects] = update(readyStateWithBlobs(), pasteEvent({ decodedByteLength: MAX_BLOB_BYTES_CLIENT }));
    expect(effects).toEqual([{ type: "send_request", body: { method: "blob/put", params: { data: "cGFzdGVk" } } }]);
    expect(state.pendingIntent).toEqual({ kind: "awaiting_blob_put", localId: 0 });
    expect(state.pendingAttachments).toEqual([{ localId: 0, status: "uploading", base64: "cGFzdGVk", mime: "image/png", width: 4, height: 2 }]);
    expect(state.nextAttachmentLocalId).toBe(1);
  });

  it("refuses when Blobs is not served, without sending blob/put", () => {
    const [state, effects] = update(readyState(), pasteEvent());
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toBeNull();
    expect(state.chat.items().some((i) => i.kind === "warning" && i.text.includes("Blobs capability"))).toBe(true);
  });

  it("refuses while the ordinary slot is busy (a turn running), without sending blob/put", () => {
    const busy: AppState = { ...readyStateWithBlobs(), turn: "running" };
    const [state, effects] = update(busy, pasteEvent());
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toBeNull();
    expect(state.chat.items().some((i) => i.kind === "notice" && i.text.includes("already in flight"))).toBe(true);
  });

  it("refuses while a switch/new/close chain already occupies the slot (pendingIntent set to something other than awaiting_blob_put)", () => {
    const busy: AppState = { ...readyStateWithBlobs(), pendingIntent: { kind: "awaiting_close" } };
    const [, effects] = update(busy, pasteEvent());
    expect(effects).toEqual([]);
  });

  it("sends blob/put on the ordinary slot and stages awaiting_blob_put -- exactly the base64 this event carried, nothing re-encoded", () => {
    const [state, effects] = update(readyStateWithBlobs(), pasteEvent({ base64: "aGVsbG8=" }));
    expect(effects).toEqual([{ type: "send_request", body: { method: "blob/put", params: { data: "aGVsbG8=" } } }]);
    expect(state.pendingIntent).toEqual({ kind: "awaiting_blob_put", localId: 0 });
    expect(state.pendingAttachments[0]?.status).toBe("uploading"); // not "staged" until blob_stored actually confirms it.
  });

  // The 2026-09-19 multi-image batch's own widening of Refusal 3: an upload ALREADY in flight
  // (from an earlier image in the same multi-select/paste/drop gesture) no longer refuses a
  // second one -- it queues, with no wire call yet and no notice (queuing is not a refusal).
  it("queues a second image behind an in-flight upload instead of refusing it -- no blob/put sent yet for the new one", () => {
    const uploadInFlight: AppState = {
      ...readyStateWithBlobs(),
      pendingIntent: { kind: "awaiting_blob_put", localId: 0 },
      pendingAttachments: [uploadingAttachment(0)],
      nextAttachmentLocalId: 1, // matches the real invariant after one real paste_image dispatch.
    };
    const [state, effects] = update(uploadInFlight, pasteEvent({ base64: "bmV3", mime: "image/gif", width: 1, height: 1 }));
    expect(effects).toEqual([]); // queued locally -- nothing new on the wire.
    expect(state.pendingIntent).toEqual({ kind: "awaiting_blob_put", localId: 0 }); // unchanged: still the FIRST upload.
    expect(state.pendingAttachments).toEqual([
      uploadingAttachment(0),
      { localId: 1, status: "uploading", base64: "bmV3", mime: "image/gif", width: 1, height: 1 },
    ]);
    expect(state.chat.items().some((i) => i.kind === "notice")).toBe(false); // queuing is an accept, not a refusal.
  });

  it("still refuses (no queue, no blob/put) when something OTHER than an in-flight upload occupies the slot, even with room under the cap", () => {
    const busy: AppState = { ...readyStateWithBlobs(), turn: "running", pendingAttachments: [stagedAttachment(0)] };
    const [state, effects] = update(busy, pasteEvent());
    expect(effects).toEqual([]);
    expect(state.pendingAttachments).toEqual([stagedAttachment(0)]); // unchanged -- refused before staging anything.
  });

  // Refusal 4 (new, the multi-image batch): the cap, `MAX_PENDING_ATTACHMENTS`'s own provenance
  // doc (no protocol limit exists; 8 is this batch's own scope decision).
  it("refuses outright, with a notice naming the cap, once MAX_PENDING_ATTACHMENTS is already staged", () => {
    const atCap: AppState = { ...readyStateWithBlobs(), pendingAttachments: Array.from({ length: MAX_PENDING_ATTACHMENTS }, (_, i) => stagedAttachment(i)) };
    const [state, effects] = update(atCap, pasteEvent());
    expect(effects).toEqual([]);
    expect(state.pendingAttachments).toHaveLength(MAX_PENDING_ATTACHMENTS); // unchanged.
    const notice = state.chat.items().find((i) => i.kind === "notice");
    expect(notice && "text" in notice ? notice.text : "").toContain(String(MAX_PENDING_ATTACHMENTS));
  });

  it("stages three images from three separate paste_image dispatches, in order, with distinct localIds -- only the first sends blob/put", () => {
    let state = readyStateWithBlobs();
    let effects;
    [state, effects] = update(state, pasteEvent({ base64: "AAA=", mime: "image/png" }));
    expect(effects).toEqual([{ type: "send_request", body: { method: "blob/put", params: { data: "AAA=" } } }]);
    [state, effects] = update(state, pasteEvent({ base64: "BBB=", mime: "image/gif" }));
    expect(effects).toEqual([]); // queued -- the first upload is still in flight.
    [state, effects] = update(state, pasteEvent({ base64: "CCC=", mime: "image/jpeg" }));
    expect(effects).toEqual([]); // queued behind the second too.

    expect(state.pendingAttachments.map((a) => a.localId)).toEqual([0, 1, 2]);
    expect(state.pendingAttachments.every((a) => a.status === "uploading")).toBe(true);
    expect(state.pendingIntent).toEqual({ kind: "awaiting_blob_put", localId: 0 }); // still the first.
  });
});

describe("discard_pending_attachment (the preview strip's own remove control)", () => {
  it("clears a staged attachment by localId, client-side only -- no wire effect", () => {
    const withStaged: AppState = { ...readyStateWithBlobs(), pendingAttachments: [stagedAttachment(0)] };
    const [state, effects] = update(withStaged, { type: "discard_pending_attachment", localId: 0 });
    expect(effects).toEqual([]);
    expect(state.pendingAttachments).toEqual([]);
  });

  it("removes the MIDDLE entry of three, leaving the other two exactly as they were and in the same order", () => {
    const withThree: AppState = {
      ...readyStateWithBlobs(),
      pendingAttachments: [stagedAttachment(0, { hash: hash("a") }), stagedAttachment(1, { hash: hash("b") }), stagedAttachment(2, { hash: hash("c") })],
    };
    const [state] = update(withThree, { type: "discard_pending_attachment", localId: 1 });
    expect(state.pendingAttachments).toEqual([stagedAttachment(0, { hash: hash("a") }), stagedAttachment(2, { hash: hash("c") })]);
  });

  it("is a defensive no-op when nothing matches the given localId", () => {
    const [state, effects] = update(readyStateWithBlobs(), { type: "discard_pending_attachment", localId: 999 });
    expect(effects).toEqual([]);
    expect(state.pendingAttachments).toEqual([]);
  });

  it("never touches pendingIntent -- discarding the entry an upload is CURRENTLY in flight for lets that upload keep running", () => {
    const uploadInFlight: AppState = { ...readyStateWithBlobs(), pendingIntent: { kind: "awaiting_blob_put", localId: 0 }, pendingAttachments: [uploadingAttachment(0)] };
    const [state, effects] = update(uploadInFlight, { type: "discard_pending_attachment", localId: 0 });
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toEqual({ kind: "awaiting_blob_put", localId: 0 }); // unchanged.
    expect(state.pendingAttachments).toEqual([]); // the entry itself is gone from the strip.
  });
});

describe("blob/put's reply (advanceBlobPut, pulled out of advanceIntent's switch like advanceTurnDiff)", () => {
  function withBlobPutInFlight(localId = 0): AppState {
    return { ...readyStateWithBlobs(), pendingIntent: { kind: "awaiting_blob_put", localId }, pendingAttachments: [uploadingAttachment(localId)] };
  }

  it("on blob_stored, stages the matching entry from the SERVER's own echoed facts (Ruling B4), clears pendingIntent, and fetches the thumbnail", () => {
    const [state, effects] = update(withBlobPutInFlight(), {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "blob_stored", hash: hash("h1"), mime: "image/png", width: 9, height: 9, size: 123 } },
    });
    // The pre-send preview strip (the 2026-09-04 drag-and-drop batch) wants a real thumbnail the
    // instant the attachment stages -- reusing `ui/Transcript.tsx`'s own `fetch_blob`/
    // `blobObjectUrls` path rather than growing a second one, mirroring `stream_event`'s own
    // image-introduction arm exactly.
    expect(effects).toEqual([{ type: "fetch_blob", hash: hash("h1") }]);
    expect(state.blobsRequested.has(hash("h1"))).toBe(true);
    expect(state.pendingIntent).toBeNull(); // nothing else queued.
    // Width/height come from the RESPONSE (9x9), not from the entry's own client measurement
    // (4x2) -- proving this is an echo of the server's facts, not a re-assertion of the client's
    // own claim.
    expect(state.pendingAttachments).toEqual([{ localId: 0, status: "staged", image: { hash: hash("h1"), mime: "image/png", width: 9, height: 9 } }]);
  });

  it("leaves OTHER entries (staged or still uploading) exactly as they were", () => {
    const state0: AppState = {
      ...readyStateWithBlobs(),
      pendingIntent: { kind: "awaiting_blob_put", localId: 1 },
      pendingAttachments: [stagedAttachment(0, { hash: hash("already-done") }), uploadingAttachment(1)],
    };
    const [state] = update(state0, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "blob_stored", hash: hash("h1"), mime: "image/png", width: 9, height: 9, size: 123 } },
    });
    expect(state.pendingAttachments).toEqual([
      stagedAttachment(0, { hash: hash("already-done") }),
      { localId: 1, status: "staged", image: { hash: hash("h1"), mime: "image/png", width: 9, height: 9 } },
    ]);
  });

  it("advances the queue: a confirmed upload with another entry still uploading immediately sends ITS blob/put too", () => {
    const state0: AppState = {
      ...readyStateWithBlobs(),
      pendingIntent: { kind: "awaiting_blob_put", localId: 0 },
      pendingAttachments: [uploadingAttachment(0, { base64: "Zmlyc3Q=" }), uploadingAttachment(1, { base64: "c2Vjb25k" })],
    };
    const [state, effects] = update(state0, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "blob_stored", hash: hash("h1"), mime: "image/png", width: 9, height: 9, size: 123 } },
    });
    expect(effects).toEqual([{ type: "fetch_blob", hash: hash("h1") }, { type: "send_request", body: { method: "blob/put", params: { data: "c2Vjb25k" } } }]);
    expect(state.pendingIntent).toEqual({ kind: "awaiting_blob_put", localId: 1 }); // moved on to the second.
    expect(state.pendingAttachments[0]?.status).toBe("staged");
    expect(state.pendingAttachments[1]?.status).toBe("uploading"); // still waiting on ITS OWN reply.
  });

  it("does not re-emit fetch_blob when the confirmed hash was already requested (e.g. it also appears earlier in the transcript)", () => {
    const seeded: AppState = { ...withBlobPutInFlight(), blobsRequested: new Set([hash("h1")]) };
    const [state, effects] = update(seeded, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "blob_stored", hash: hash("h1"), mime: "image/png", width: 9, height: 9, size: 123 } },
    });
    expect(effects).toEqual([]);
    expect(state.pendingAttachments[0]).toEqual({ localId: 0, status: "staged", image: { hash: hash("h1"), mime: "image/png", width: 9, height: 9 } });
  });

  it("on a reply error, pushes the error, drops ONLY the failed entry, and clears pendingIntent when nothing else is queued", () => {
    const error: RpcError = { code: -32600, message: "bad frame", data: null };
    const [state, effects] = update(withBlobPutInFlight(), { type: "rpc_reply", outcome: { ok: false, error } });
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toBeNull();
    expect(state.pendingAttachments).toEqual([]); // the failed entry is gone, not left "uploading" forever.
    expect(state.chat.items().some((i) => i.kind === "error")).toBe(true);
  });

  it("on a reply error, still advances the queue to whatever was staged behind the failed upload (partial completion, failure branch)", () => {
    const state0: AppState = {
      ...readyStateWithBlobs(),
      pendingIntent: { kind: "awaiting_blob_put", localId: 0 },
      pendingAttachments: [uploadingAttachment(0), uploadingAttachment(1, { base64: "bmV4dA==" })],
    };
    const error: RpcError = { code: -32600, message: "bad frame", data: null };
    const [state, effects] = update(state0, { type: "rpc_reply", outcome: { ok: false, error } });
    expect(effects).toEqual([{ type: "send_request", body: { method: "blob/put", params: { data: "bmV4dA==" } } }]);
    expect(state.pendingIntent).toEqual({ kind: "awaiting_blob_put", localId: 1 });
    expect(state.pendingAttachments).toEqual([uploadingAttachment(1, { base64: "bmV4dA==" })]); // the failed one (0) is gone.
  });

  it("a blob_stored for an entry already removed by discard_pending_attachment drops the confirmed image and advances the queue", () => {
    const state0: AppState = {
      ...readyStateWithBlobs(),
      pendingIntent: { kind: "awaiting_blob_put", localId: 0 },
      pendingAttachments: [uploadingAttachment(1, { base64: "cXVldWVk" })], // entry 0 already discarded -- only 1 remains.
    };
    const [state, effects] = update(state0, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "blob_stored", hash: hash("h1"), mime: "image/png", width: 9, height: 9, size: 123 } },
    });
    // No fetch_blob for the discarded entry's hash -- nothing is left to show a thumbnail for.
    expect(effects).toEqual([{ type: "send_request", body: { method: "blob/put", params: { data: "cXVldWVk" } } }]);
    expect(state.pendingIntent).toEqual({ kind: "awaiting_blob_put", localId: 1 }); // queue still advances.
    expect(state.pendingAttachments).toEqual([uploadingAttachment(1, { base64: "cXVldWVk" })]); // unaffected.
  });

  it("a reply of the wrong shape (not blob_stored) is a defensive no-op, same as every other PendingIntent arm", () => {
    const [state] = update(withBlobPutInFlight(), {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "sessions", sessions: [] } },
    });
    expect(state.pendingIntent).toEqual({ kind: "awaiting_blob_put", localId: 0 });
    expect(state.pendingAttachments).toEqual([uploadingAttachment(0)]);
  });
});

describe("submit_turn carries every staged entry of pendingAttachments", () => {
  function withAttachments(): AppState {
    return {
      ...readyStateWithBlobs(),
      pendingAttachments: [stagedAttachment(0, { hash: hash("h1") }), uploadingAttachment(1), stagedAttachment(2, { hash: hash("h2"), width: 3, height: 3 })],
    };
  }

  it("includes every STAGED image's content block, in array order, after the text -- an uploading entry contributes nothing", () => {
    const [state, effects] = update(withAttachments(), { type: "submit_turn", text: "look at this" });
    expect(effects).toEqual([
      {
        type: "send_request",
        body: {
          method: "turn/submit",
          params: {
            session: sessionId("s1"),
            content: [
              { type: "text", text: "look at this" },
              { type: "image", hash: hash("h1"), mime: "image/png", width: 9, height: 9 },
              { type: "image", hash: hash("h2"), mime: "image/png", width: 3, height: 3 },
            ],
            effort: null,
          },
        },
      },
    ]);
    expect(state.pendingAttachments).toEqual([]);
  });

  it("clears pendingAttachments WHOLESALE -- the still-uploading entry is dropped from the composer's view too, not only the staged ones actually sent", () => {
    const [state] = update(withAttachments(), { type: "submit_turn", text: "look at this" });
    expect(state.pendingAttachments).toEqual([]);
  });

  it("the pending echo carries every staged image as an image marker, in the same order", () => {
    const [state] = update(withAttachments(), { type: "submit_turn", text: "look at this" });
    const echo = state.chat.items().at(-1);
    expect(echo).toMatchObject({
      kind: "user",
      text: "look at this",
      echo: "pending",
      images: [
        { hash: hash("h1"), mime: "image/png", width: 9, height: 9 },
        { hash: hash("h2"), mime: "image/png", width: 3, height: 3 },
      ],
    });
  });

  it("an ordinary submit with NO staged attachments is unaffected (regression: text-only submits keep sending exactly one content block)", () => {
    const [, effects] = update(readyStateWithBlobs(), { type: "submit_turn", text: "hi" });
    expect(effects).toEqual([
      { type: "send_request", body: { method: "turn/submit", params: { session: sessionId("s1"), content: [{ type: "text", text: "hi" }], effort: null } } },
    ]);
  });
});

describe("stream_event's own fetch_blob triggering (gui.md §8 item 7, batch G2)", () => {
  function userMessageWithImage(seq: number, imageHash: BlobHash): Event {
    return {
      seq: seq as never,
      session: sessionId("s1"),
      at: 0 as never,
      body: {
        surface: {
          type: "user_message",
          step: 0 as never,
          slot: 0,
          origin: "human",
          content: [{ type: "image", hash: imageHash, mime: "image/png", width: 3, height: 3 }],
        },
      },
    };
  }

  it("emits ONE fetch_blob effect for a new image hash when Blobs is served", () => {
    const [state, effects] = update(readyStateWithBlobs(), { type: "stream_event", event: userMessageWithImage(1, hash("new-hash")) });
    expect(effects).toEqual([{ type: "fetch_blob", hash: hash("new-hash") }]);
    expect(state.blobsRequested.has(hash("new-hash"))).toBe(true);
  });

  it("never emits fetch_blob when Blobs is unserved", () => {
    const [, effects] = update(readyState(), { type: "stream_event", event: userMessageWithImage(1, hash("unserved-hash")) });
    expect(effects).toEqual([]);
  });

  it("does not re-emit fetch_blob for a hash already in blobsRequested, even from a different event", () => {
    const seeded: AppState = { ...readyStateWithBlobs(), blobsRequested: new Set([hash("dup")]) };
    const [, effects] = update(seeded, { type: "stream_event", event: userMessageWithImage(2, hash("dup")) });
    expect(effects).toEqual([]);
  });
});

describe("blob_fetched / blob_fetch_failed", () => {
  it("blob_fetched records the object URL, readable by hash", () => {
    const [state] = update(initialState(), { type: "blob_fetched", hash: hash("h1"), objectUrl: "blob:fake-1" });
    expect(state.blobObjectUrls.get(hash("h1"))).toBe("blob:fake-1");
  });

  it("blob_fetch_failed is a documented no-op -- no crash, no entry added", () => {
    const [state, effects] = update(initialState(), { type: "blob_fetch_failed", hash: hash("missing") });
    expect(effects).toEqual([]);
    expect(state.blobObjectUrls.has(hash("missing"))).toBe(false);
  });
});

describe("build_stamp_mismatch (maintainer ruling 2026-08-30)", () => {
  it("starts false and latches true, non-fatally -- everything else is untouched", () => {
    expect(initialState().buildStampStale).toBe(false);

    const before = { ...initialState(), connection: { type: "connected" as const } };
    const [state, effects] = update(before, { type: "build_stamp_mismatch" });

    expect(state.buildStampStale).toBe(true);
    expect(effects).toEqual([]);
    // Non-fatal: the connection status this event arrived alongside is untouched -- this event
    // never tears anything down.
    expect(state.connection).toEqual({ type: "connected" });
  });

  it("is sticky -- a second dispatch (or any unrelated one) never flips it back", () => {
    const [once] = update(initialState(), { type: "build_stamp_mismatch" });
    const [twice] = update(once, { type: "connection_status", status: { type: "connected" } });
    expect(twice.buildStampStale).toBe(true);
  });
});

// ---------------------------------------------------------------------------------------
// `fetch_turn_diff` (Task 11, diffs.md §5.2/§6.3): the ordinary-slot request Task 12's own
// "View diff" control will dispatch. Task 11's own "Tests first" list, items 3 and 4, live
// here (item 1, "every VcsStatus variant maps to a distinct rendered state," and item 2, "an
// empty-files Captured turn still projects an item," are `projection/chat.test.ts`'s -- the
// projection is pure and needs no `AppState` at all).
// ---------------------------------------------------------------------------------------

function workspaceSnapshottedEvent(turn: number, seqNum = 0): Event {
  return {
    seq: seqNum as never,
    session: sessionId("s1"),
    at: 0 as never,
    body: {
      journal: {
        type: "workspace_snapshotted",
        turn: turn as never,
        status: { status: "captured", root: "/repo", base: "a".repeat(40) as never, head: "b".repeat(40) as never },
        files: [{ path: "a.txt", previous_path: null, status: "modified", added: 3, removed: 1 }],
        truncated: false,
        omitted_files: 0,
      },
    },
  };
}

function noSnapshotError(turn: number): RpcError {
  return {
    code: -32008,
    message: "no derivable diff",
    data: { kind: "no_snapshot", session: sessionId("s1"), turn: turn as never, reason: { reason: "refs_missing" } },
  };
}

describe("fetch_turn_diff (Task 11, diffs.md §5.2/§6.3)", () => {
  it("sends turn/diff on the ordinary slot, marks the entry loading, and installs the pendingIntent", () => {
    const [state, effects] = update(readyState(), { type: "fetch_turn_diff", session: sessionId("s1"), turn: 3 as never });
    expect(effects).toEqual([
      { type: "send_request", body: { method: "turn/diff", params: { session: sessionId("s1"), turn: 3 as never, paths: [] } } },
    ]);
    expect(state.pendingIntent).toEqual({ kind: "awaiting_turn_diff", session: sessionId("s1"), turn: 3 as never });
    expect(state.diffs.get("s1:3")).toEqual({ kind: "loading" });
  });

  it("refuses while the ordinary slot is busy (a turn running), without sending turn/diff -- diffs.md §6.3", () => {
    const busy: AppState = { ...readyState(), turn: "running" };
    const [state, effects] = update(busy, { type: "fetch_turn_diff", session: sessionId("s1"), turn: 3 as never });
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toBeNull();
    expect(state.diffs.has("s1:3")).toBe(false);
    expect(state.chat.items().some((i) => i.kind === "notice" && i.text.includes("already in flight"))).toBe(true);
  });

  it("test 3: a repeated fetch for a turn already loading is served from the store, never re-issued", () => {
    const [loading] = update(readyState(), { type: "fetch_turn_diff", session: sessionId("s1"), turn: 3 as never });
    const [state, effects] = update(loading, { type: "fetch_turn_diff", session: sessionId("s1"), turn: 3 as never });
    expect(effects).toEqual([]); // no second send_request.
    expect(state.diffs.get("s1:3")).toEqual({ kind: "loading" });
  });

  it("a different turn is unaffected by another turn's in-flight fetch (dedup is keyed, not global)", () => {
    const busy: AppState = { ...readyState(), pendingIntent: { kind: "awaiting_turn_diff", session: sessionId("s1"), turn: 3 as never } };
    const [state, effects] = update(busy, { type: "fetch_turn_diff", session: sessionId("s1"), turn: 4 as never });
    // Refused, same as any other ordinary request attempted while the slot is busy -- but the
    // REFUSAL is what proves the dedup is a store lookup, not a blanket "already fetching
    // something" flag: turn 4 has no entry in `diffs` at all, so `shouldIssueDiffFetch` alone
    // would have allowed it; `isOrdinarySlotBusy` is the thing that actually says no here.
    expect(effects).toEqual([]);
    expect(state.diffs.has("s1:4")).toBe(false);
  });

  it("on a turn_diff reply, stores the loaded diff and clears pendingIntent -- test 4's positive half", () => {
    const loading: AppState = { ...readyState(), pendingIntent: { kind: "awaiting_turn_diff", session: sessionId("s1"), turn: 3 as never }, diffs: new Map([["s1:3", { kind: "loading" }]]) };
    const [state, effects] = update(loading, {
      type: "rpc_reply",
      outcome: {
        ok: true,
        value: {
          type: "turn_diff",
          session: sessionId("s1"),
          turn: 3 as never,
          base: "a".repeat(40) as never,
          head: "b".repeat(40) as never,
          text: "diff --git a/a.txt b/a.txt\n",
          truncated: false,
          omitted_files: 0,
          total_bytes: 30,
        },
      },
    });
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toBeNull();
    expect(state.diffs.get("s1:3")).toEqual({
      kind: "loaded",
      diff: {
        base: "a".repeat(40),
        head: "b".repeat(40),
        text: "diff --git a/a.txt b/a.txt\n",
        truncated: false,
        omittedFiles: 0,
        totalBytes: 30,
      },
    });
  });

  it("test 4: a no_snapshot reply transitions the entry to its reason, and does NOT clear the manifest already on screen", () => {
    // Seed the manifest exactly as it would arrive in practice -- the `WorkspaceSnapshotted`
    // journal event, over `stream_event`, well before anyone ever clicks "View diff".
    let state = readyState();
    [state] = update(state, { type: "stream_event", event: workspaceSnapshottedEvent(3) });
    const manifestItemBefore = state.chat.items().find((i) => i.kind === "workspace_snapshotted");
    expect(manifestItemBefore).toBeDefined();

    [state] = update(state, { type: "fetch_turn_diff", session: sessionId("s1"), turn: 3 as never });
    expect(state.diffs.get("s1:3")).toEqual({ kind: "loading" });

    [state] = update(state, { type: "rpc_reply", outcome: { ok: false, error: noSnapshotError(3) } });

    expect(state.pendingIntent).toBeNull();
    expect(state.diffs.get("s1:3")).toEqual({ kind: "no_snapshot", reason: { reason: "refs_missing" } });
    // The manifest item is byte-for-byte the same object it was before the failed fetch -- this
    // store and the chat projection are separate, and nothing in `advanceTurnDiff` ever touches
    // `state.chat` on the `no_snapshot` path (`runtime/diffs.ts`'s own module doc).
    const manifestItemAfter = state.chat.items().find((i) => i.kind === "workspace_snapshotted");
    expect(manifestItemAfter).toEqual(manifestItemBefore);
    // And no generic chat error notice was pushed for this honest, typed reason either.
    expect(state.chat.items().some((i) => i.kind === "error")).toBe(false);

    // Served from the store on a later fetch attempt -- never re-issued.
    const [after, effects] = update(state, { type: "fetch_turn_diff", session: sessionId("s1"), turn: 3 as never });
    expect(effects).toEqual([]);
    expect(after.diffs.get("s1:3")).toEqual({ kind: "no_snapshot", reason: { reason: "refs_missing" } });
  });

  it("any OTHER reply error (not no_snapshot) keeps the generic chat rendering and clears the loading entry so a retry is possible", () => {
    const loading: AppState = { ...readyState(), pendingIntent: { kind: "awaiting_turn_diff", session: sessionId("s1"), turn: 3 as never }, diffs: new Map([["s1:3", { kind: "loading" }]]) };
    const error: RpcError = { code: -32600, message: "bad frame", data: null };
    const [state] = update(loading, { type: "rpc_reply", outcome: { ok: false, error } });
    expect(state.pendingIntent).toBeNull();
    expect(state.diffs.has("s1:3")).toBe(false); // free to retry -- not a resolved answer.
    expect(state.chat.items().some((i) => i.kind === "error")).toBe(true);
  });

  it("a reply of the wrong shape (not turn_diff) is a defensive no-op, same as every other PendingIntent arm", () => {
    const loading: AppState = { ...readyState(), pendingIntent: { kind: "awaiting_turn_diff", session: sessionId("s1"), turn: 3 as never }, diffs: new Map([["s1:3", { kind: "loading" }]]) };
    const [state] = update(loading, { type: "rpc_reply", outcome: { ok: true, value: { type: "sessions", sessions: [] } } });
    expect(state.pendingIntent).toEqual({ kind: "awaiting_turn_diff", session: sessionId("s1"), turn: 3 as never });
    expect(state.diffs.get("s1:3")).toEqual({ kind: "loading" });
  });

  it("a transport loss reverts a stuck loading entry back to absent, freeing a later retry", () => {
    const loading: AppState = { ...readyState(), diffs: new Map([["s1:3", { kind: "loading" }]]) };
    const [state] = update(loading, { type: "connection_status", status: { type: "reconnecting", attempt: 1, retryInSeconds: 3 } });
    expect(state.diffs.has("s1:3")).toBe(false);
  });

  it("a transport loss leaves a resolved (loaded/no_snapshot) entry untouched -- only loading is stuck", () => {
    const resolved: AppState = {
      ...readyState(),
      diffs: new Map([["s1:3", { kind: "no_snapshot", reason: { reason: "no_such_turn" } }]]),
    };
    const [state] = update(resolved, { type: "connection_status", status: { type: "reconnecting", attempt: 1, retryInSeconds: 3 } });
    expect(state.diffs.get("s1:3")).toEqual({ kind: "no_snapshot", reason: { reason: "no_such_turn" } });
  });
});

// ---------------------------------------------------------------------------------------
// `compactionOutcomeSentence` (compaction.md §9.1 item 2, compaction-plan.md Task 12): the
// projection maps every `CompactionOutcome` variant to a distinct rendered sentence, with the
// honesty-at-field-granularity rule applied to `Compacted`'s own token delta.
// ---------------------------------------------------------------------------------------

describe("compactionOutcomeSentence", () => {
  it("Compacted (prune): names the strategy and the shadow count, no token delta", () => {
    const outcome: CompactionOutcome = {
      outcome: "compacted",
      strategy: "prune",
      range: { from: { turn: 0 as never, step: 0 }, through: { turn: 0 as never, step: 5 } },
      shadows: [1 as never, 2 as never, 3 as never],
      tokens_before: null,
      tokens_after: null,
    };
    const text = compactionOutcomeSentence(outcome);
    expect(text).toContain("prune");
    expect(text).toContain("3 shadows appended");
    // A `null -> null` (or fabricated `0 -> 0`) delta would be a lie for a Prune outcome --
    // Constraint 17/the compacted row's own honesty rule, restated at sentence granularity.
    expect(text).not.toContain("→");
  });

  it("Compacted (summarize): names the strategy, the shadow count, AND the tokens_before -> tokens_after delta", () => {
    const outcome: CompactionOutcome = {
      outcome: "compacted",
      strategy: "summarize",
      range: { from: { turn: 0 as never, step: 0 }, through: { turn: 0 as never, step: 5 } },
      shadows: [1 as never],
      tokens_before: 1200n,
      tokens_after: 400n,
    };
    const text = compactionOutcomeSentence(outcome);
    expect(text).toContain("summarize");
    expect(text).toContain("1 shadow appended");
    expect(text).toContain("1200 → 400 tokens");
  });

  it("NothingToDo: an honest 'nothing to compact', not a dead button", () => {
    expect(compactionOutcomeSentence({ outcome: "nothing_to_do" })).toBe("nothing to compact");
  });

  it("Rejected: names the reason", () => {
    expect(compactionOutcomeSentence({ outcome: "rejected", reason: "net reclamation too small" })).toBe(
      "compaction rejected: net reclamation too small",
    );
  });

  it("Unavailable: each of the four reasons gets its own human sentence", () => {
    const reasons: CompactionOutcome[] = [
      { outcome: "unavailable", reason: "no_context_window" },
      { outcome: "unavailable", reason: "no_usage_observed" },
      { outcome: "unavailable", reason: "budget_exhausted" },
      { outcome: "unavailable", reason: "no_provider" },
    ];
    const sentences = reasons.map(compactionOutcomeSentence);
    for (const s of sentences) {
      expect(s.startsWith("compaction unavailable: ")).toBe(true);
    }
    // Every reason renders DISTINCT text -- a human reading the transcript can tell which of the
    // four facts is missing, not just that something is.
    expect(new Set(sentences).size).toBe(4);
  });

  it("RangeIllegal: names the detail", () => {
    expect(compactionOutcomeSentence({ outcome: "range_illegal", detail: "range crosses an unanswered call" })).toBe(
      "compaction failed: range crosses an unanswered call",
    );
  });

  it("every CompactionOutcome variant maps to a DISTINCT rendered sentence", () => {
    const outcomes: CompactionOutcome[] = [
      {
        outcome: "compacted",
        strategy: "prune",
        range: { from: { turn: 0 as never, step: 0 }, through: { turn: 0 as never, step: 5 } },
        shadows: [1 as never],
        tokens_before: null,
        tokens_after: null,
      },
      { outcome: "nothing_to_do" },
      { outcome: "rejected", reason: "r" },
      { outcome: "unavailable", reason: "no_provider" },
      { outcome: "range_illegal", detail: "d" },
    ];
    const sentences = outcomes.map(compactionOutcomeSentence);
    expect(new Set(sentences).size).toBe(outcomes.length);
  });
});

// ---------------------------------------------------------------------------------------
// `compact` (compaction.md §9.1 item 2, compaction-plan.md Task 12): the `/compact` command's
// own ordinary-slot request, mirroring `fetch_turn_diff`'s own describe block above.
// ---------------------------------------------------------------------------------------

describe("compact (compaction.md §9.1 item 2, compaction-plan.md Task 12)", () => {
  it("sends turn/compact on the ordinary slot with both fields null, and installs the pendingIntent", () => {
    const [state, effects] = update(readyState(), { type: "compact" });
    expect(effects).toEqual([
      { type: "send_request", body: { method: "turn/compact", params: { session: sessionId("s1"), range: null, strategy: null } } },
    ]);
    expect(state.pendingIntent).toEqual({ kind: "awaiting_compact" });
  });

  it("refuses while the ordinary slot is busy (a turn running), without sending turn/compact", () => {
    const busy: AppState = { ...readyState(), turn: "running" };
    const [state, effects] = update(busy, { type: "compact" });
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toBeNull();
    expect(state.chat.items().some((i) => i.kind === "notice" && i.text.includes("already in flight"))).toBe(true);
  });

  it("is a no-op with no session yet", () => {
    const [state, effects] = update(initialState(), { type: "compact" });
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toBeNull();
  });

  it("on a compacted reply, pushes the outcome's own sentence as a notice and clears pendingIntent", () => {
    const awaiting: AppState = { ...readyState(), pendingIntent: { kind: "awaiting_compact" } };
    const [state, effects] = update(awaiting, {
      type: "rpc_reply",
      outcome: {
        ok: true,
        value: {
          type: "compacted",
          session: sessionId("s1"),
          outcome: { outcome: "nothing_to_do" },
        },
      },
    });
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toBeNull();
    expect(state.chat.items().some((i) => i.kind === "notice" && i.text === "nothing to compact")).toBe(true);
  });

  it("a reply of the wrong shape (not compacted) is a defensive no-op, same as every other PendingIntent arm", () => {
    const awaiting: AppState = { ...readyState(), pendingIntent: { kind: "awaiting_compact" } };
    const [state] = update(awaiting, { type: "rpc_reply", outcome: { ok: true, value: { type: "sessions", sessions: [] } } });
    expect(state.pendingIntent).toEqual({ kind: "awaiting_compact" });
  });

  it("an RpcError reply renders the generic chat error and clears pendingIntent", () => {
    const awaiting: AppState = { ...readyState(), pendingIntent: { kind: "awaiting_compact" } };
    const error: RpcError = { code: -32600, message: "bad frame", data: null };
    const [state] = update(awaiting, { type: "rpc_reply", outcome: { ok: false, error } });
    expect(state.pendingIntent).toBeNull();
    expect(state.chat.items().some((i) => i.kind === "error")).toBe(true);
  });
});

// ---------------------------------------------------------------------------------------
// `set_mode` (permission-modes-plan.md Task 9, permission-modes.md §12.1): the mode chip's own
// click/keyboard toggle, mirroring `compact`'s own describe block above (SLOT_BOUND, refused
// rather than queued when busy, one-shot `pendingIntent` with no extra fields to correlate a
// reply against).
// ---------------------------------------------------------------------------------------

describe("set_mode (permission-modes-plan.md Task 9, auto-mode-plan.md Task 9, permission-modes.md §12.1)", () => {
  it("sends session/setMode with the NEXT mode in the fixed cycle (ask -> auto)", () => {
    const [state, effects] = update(readyStateWithMode("ask"), { type: "set_mode" });
    expect(effects).toEqual([
      { type: "send_request", body: { method: "session/setMode", params: { session: sessionId("s1"), mode: "auto" } } },
    ]);
    expect(state.pendingIntent).toEqual({ kind: "awaiting_set_mode" });
  });

  it("cycles onward too -- plan asks for ask, closing the loop", () => {
    const [, effects] = update(readyStateWithMode("plan"), { type: "set_mode" });
    expect(effects).toEqual([
      { type: "send_request", body: { method: "session/setMode", params: { session: sessionId("s1"), mode: "ask" } } },
    ]);
  });

  // auto-mode-plan.md Task 9: the cycle's third leg -- auto asks for plan, so three clicks from
  // any starting mode return to that same mode (`ask -> auto -> plan -> ask`).
  it("auto's own row -- cycling from auto asks for plan", () => {
    const [, effects] = update(readyStateWithMode("auto"), { type: "set_mode" });
    expect(effects).toEqual([
      { type: "send_request", body: { method: "session/setMode", params: { session: sessionId("s1"), mode: "plan" } } },
    ]);
  });

  it("three clicks cycle back to the starting mode, from any starting mode", () => {
    const modes: PermissionMode[] = ["ask", "auto", "plan"];
    for (const start of modes) {
      let state = readyStateWithMode(start);
      for (let i = 0; i < 3; i++) {
        const [next, effects] = update(state, { type: "set_mode" });
        const request = effects[0];
        if (request === undefined || request.type !== "send_request" || request.body.method !== "session/setMode") {
          throw new Error("expected a session/setMode request");
        }
        state = { ...next, pendingIntent: null, mode: (request.body.params as { mode: PermissionMode }).mode };
      }
      expect(state.mode).toBe(start);
    }
  });

  it("refuses while the ordinary slot is busy (a turn running), without sending session/setMode", () => {
    const busy: AppState = { ...readyStateWithMode("ask"), turn: "running" };
    const [state, effects] = update(busy, { type: "set_mode" });
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toBeNull();
    expect(state.chat.items().some((i) => i.kind === "notice" && i.text.includes("already in flight"))).toBe(true);
  });

  it("is a no-op with no session yet", () => {
    const [state, effects] = update(initialState(), { type: "set_mode" });
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toBeNull();
  });

  it("is a no-op when the session's own mode is not loaded yet (Ruling P7's null window) -- there is nothing to toggle against", () => {
    const [state, effects] = update(readyState(), { type: "set_mode" });
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toBeNull();
  });

  it("on a mode_set reply with pending: false, advances mode and clears modePendingTo/pendingIntent", () => {
    const awaiting: AppState = { ...readyStateWithMode("ask"), pendingIntent: { kind: "awaiting_set_mode" } };
    const [state, effects] = update(awaiting, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "mode_set", session: sessionId("s1"), mode: "plan", pending: false } },
    });
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toBeNull();
    expect(state.mode).toBe("plan");
    expect(state.modePendingTo).toBeNull();
  });

  it("on a mode_set reply with pending: true, records modePendingTo but leaves mode UNCHANGED (§5.3's fold rule)", () => {
    const awaiting: AppState = { ...readyStateWithMode("ask"), pendingIntent: { kind: "awaiting_set_mode" } };
    const [state, effects] = update(awaiting, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "mode_set", session: sessionId("s1"), mode: "plan", pending: true } },
    });
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toBeNull();
    expect(state.mode).toBe("ask");
    expect(state.modePendingTo).toBe("plan");
  });

  it("a reply of the wrong shape (not mode_set) is a defensive no-op, same as every other PendingIntent arm", () => {
    const awaiting: AppState = { ...readyStateWithMode("ask"), pendingIntent: { kind: "awaiting_set_mode" } };
    const [state] = update(awaiting, { type: "rpc_reply", outcome: { ok: true, value: { type: "sessions", sessions: [] } } });
    expect(state.pendingIntent).toEqual({ kind: "awaiting_set_mode" });
  });

  it("an RpcError reply renders the generic chat error and clears pendingIntent", () => {
    const awaiting: AppState = { ...readyStateWithMode("ask"), pendingIntent: { kind: "awaiting_set_mode" } };
    const error: RpcError = { code: -32600, message: "bad frame", data: null };
    const [state] = update(awaiting, { type: "rpc_reply", outcome: { ok: false, error } });
    expect(state.pendingIntent).toBeNull();
    expect(state.chat.items().some((i) => i.kind === "error")).toBe(true);
  });
});

// ---------------------------------------------------------------------------------------
// `set_mode` WITH a `target` (ui-mac-native-plan.md T1b): the picker's direct request. It must go
// through the same request path and the same guards as the chip's cycle above, differing only in
// WHICH mode it asks for and in treating "the mode already in effect" as a no-op.
// ---------------------------------------------------------------------------------------

describe("set_mode with a target (ui-mac-native-plan.md T1b)", () => {
  const MODES: readonly PermissionMode[] = ["ask", "auto", "plan"];

  function setModeRequest(mode: PermissionMode) {
    return { type: "send_request", body: { method: "session/setMode", params: { session: sessionId("s1"), mode } } };
  }

  function noticeCount(state: AppState): number {
    return state.chat.items().filter((i) => i.kind === "notice").length;
  }

  it("requests exactly the target -- not the cycle's next mode (ask asking for plan skips auto)", () => {
    const state = readyStateWithMode("ask");
    const [cycled, cycleEffects] = update(state, { type: "set_mode" });
    const [picked, pickedEffects] = update(state, { type: "set_mode", target: "plan" });

    expect(cycleEffects).toEqual([setModeRequest("auto")]);
    expect(pickedEffects).toEqual([setModeRequest("plan")]);
    // One request path: the same one-shot intent, so the reply is handled identically.
    expect(picked.pendingIntent).toEqual({ kind: "awaiting_set_mode" });
    expect(picked.pendingIntent).toEqual(cycled.pendingIntent);
  });

  it("every ordered pair of DIFFERENT modes sends exactly that target, once", () => {
    for (const current of MODES) {
      for (const target of MODES.filter((m) => m !== current)) {
        const [state, effects] = update(readyStateWithMode(current), { type: "set_mode", target });
        expect(effects, `${current} -> ${target}`).toEqual([setModeRequest(target)]);
        expect(state.pendingIntent).toEqual({ kind: "awaiting_set_mode" });
      }
    }
  });

  it("naming the mode already in effect sends nothing, says nothing and takes no slot -- for every mode", () => {
    for (const current of MODES) {
      const before = readyStateWithMode(current);
      const [state, effects] = update(before, { type: "set_mode", target: current });
      expect(effects, current).toEqual([]);
      expect(state.pendingIntent, current).toBeNull();
      expect(state.mode, current).toBe(current);
      expect(noticeCount(state), current).toBe(0);
    }
  });

  it("without a target the same state still cycles -- the picker form did not change the chip's behaviour", () => {
    for (const [current, next] of [
      ["ask", "auto"],
      ["auto", "plan"],
      ["plan", "ask"],
    ] as const) {
      const [, effects] = update(readyStateWithMode(current), { type: "set_mode" });
      expect(effects, current).toEqual([setModeRequest(next)]);
    }
  });

  it("is refused while the ordinary slot is busy -- a turn running -- with the usual notice, sending nothing", () => {
    const busy: AppState = { ...readyStateWithMode("ask"), turn: "running" };
    const [state, effects] = update(busy, { type: "set_mode", target: "plan" });
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toBeNull();
    expect(state.chat.items().some((i) => i.kind === "notice" && i.text.includes("already in flight"))).toBe(true);
  });

  it("is refused while another ordinary request is in flight, the same way", () => {
    const busy: AppState = { ...readyStateWithMode("ask"), pendingIntent: { kind: "awaiting_compact" } };
    const [state, effects] = update(busy, { type: "set_mode", target: "plan" });
    expect(effects).toEqual([]);
    // The request already in flight keeps the slot; the refusal must not clobber it.
    expect(state.pendingIntent).toEqual({ kind: "awaiting_compact" });
    expect(state.chat.items().some((i) => i.kind === "notice" && i.text.includes("already in flight"))).toBe(true);
  });

  it("naming the mode already in effect while the slot is busy is silent -- there was nothing to refuse", () => {
    const busy: AppState = { ...readyStateWithMode("ask"), turn: "running" };
    const [state, effects] = update(busy, { type: "set_mode", target: "ask" });
    expect(effects).toEqual([]);
    expect(noticeCount(state)).toBe(0);
  });

  it("is a no-op with no session yet, target or not", () => {
    const [state, effects] = update(initialState(), { type: "set_mode", target: "plan" });
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toBeNull();
  });

  it("is a no-op while the session's own mode is not loaded yet (Ruling P7's null window), same guard as the cycle", () => {
    const [state, effects] = update(readyState(), { type: "set_mode", target: "plan" });
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toBeNull();
  });

  // The server decides idempotence against the EFFECTIVE target -- the mode in force overlaid by
  // an outstanding `pending: true` request (`decide_set_mode`, Rulings P9/P9a) -- so "the mode
  // already in effect" is the same overlay here. `ui/ModeChip.tsx` labels this state with the
  // pending target ("plan · next turn"), so the target is also what a surface mirroring the chip
  // would show as current.
  describe("with a change already pending (a mid-turn choice that has not taken effect)", () => {
    const pendingPlan: AppState = { ...readyStateWithMode("ask"), modePendingTo: "plan" };

    it("re-naming the outstanding target is a no-op, as it is on the server", () => {
      const [state, effects] = update(pendingPlan, { type: "set_mode", target: "plan" });
      expect(effects).toEqual([]);
      expect(state.pendingIntent).toBeNull();
      expect(state.modePendingTo).toBe("plan");
    });

    it("naming the mode still IN FORCE sends: that is the server's cancellation (Ruling P9a), not a no-op", () => {
      const [state, effects] = update(pendingPlan, { type: "set_mode", target: "ask" });
      expect(effects).toEqual([setModeRequest("ask")]);
      expect(state.pendingIntent).toEqual({ kind: "awaiting_set_mode" });
    });

    it("naming a third mode sends it, replacing the outstanding one", () => {
      const [, effects] = update(pendingPlan, { type: "set_mode", target: "auto" });
      expect(effects).toEqual([setModeRequest("auto")]);
    });
  });

  it("the reply to a targeted request is folded exactly like the cycle's: mode_set { pending: false } advances the mode", () => {
    const [sent] = update(readyStateWithMode("ask"), { type: "set_mode", target: "plan" });
    const [after, effects] = update(sent, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "mode_set", session: sessionId("s1"), mode: "plan", pending: false } },
    });
    expect(effects).toEqual([]);
    expect(after.pendingIntent).toBeNull();
    expect(after.mode).toBe("plan");
    expect(after.modePendingTo).toBeNull();
  });
});

// ---------------------------------------------------------------------------------------
// `AppState.mode`'s own FOLD (permission-modes.md §5.3: "`to` if `!pending`, unchanged if
// `pending`"), driven off `JournalEvent::PermissionModeChanged` -- mirrors `AppState.todos`'s own
// describe block (`todoUpdatedEvent`'s twin, gated to the active session the same way).
// ---------------------------------------------------------------------------------------

describe("AppState.mode -- the fold (permission-modes.md §5.3), advanced by PermissionModeChanged", () => {
  it("a PermissionModeChanged with pending: false advances mode and clears modePendingTo", () => {
    const [next] = update(readyStateWithMode("ask"), { type: "stream_event", event: permissionModeChangedEvent(1, "ask", "plan", false) });
    expect(next.mode).toBe("plan");
    expect(next.modePendingTo).toBeNull();
  });

  it("a PermissionModeChanged with pending: true leaves mode UNCHANGED and records modePendingTo -- §5.3's own fold rule", () => {
    const [next] = update(readyStateWithMode("ask"), { type: "stream_event", event: permissionModeChangedEvent(1, "ask", "plan", true) });
    expect(next.mode).toBe("ask");
    expect(next.modePendingTo).toBe("plan");
  });

  it("the matching pending: false twin then advances mode and clears modePendingTo (spec §7.1's two-event shape)", () => {
    let state = readyStateWithMode("ask");
    [state] = update(state, { type: "stream_event", event: permissionModeChangedEvent(1, "ask", "plan", true) });
    expect(state.modePendingTo).toBe("plan");
    expect(state.mode).toBe("ask");
    [state] = update(state, { type: "stream_event", event: permissionModeChangedEvent(2, "ask", "plan", false) });
    expect(state.mode).toBe("plan");
    expect(state.modePendingTo).toBeNull();
  });

  it("applies uniformly to a change made by ANOTHER client -- the fold does not care who issued it, and this client never sent a session/setMode of its own (no awaiting_set_mode pendingIntent anywhere in this test)", () => {
    const [next] = update(readyStateWithMode("ask"), { type: "stream_event", event: permissionModeChangedEvent(1, "ask", "plan", false) });
    expect(next.mode).toBe("plan");
  });

  it("a PermissionModeChanged for a session other than the one on screen (a stray fan-out frame) does not leak in", () => {
    const foreign = permissionModeChangedEvent(1, "ask", "plan", false, sessionId("s2"));
    const [next] = update(readyStateWithMode("ask"), { type: "stream_event", event: foreign });
    expect(next.mode).toBe("ask");
    expect(next.modePendingTo).toBeNull();
  });
});

// ---------------------------------------------------------------------------------------
// `open_skill_menu` / `awaiting_skills` (skills.md §10.2, skills-plan.md Task 16): the
// composer's own `/` menu's own ordinary-slot request, mirroring `compact`'s own describe
// block above (SLOT_BOUND, refused rather than queued when busy, no `pendingIntent` extra
// fields to correlate a reply against).
// ---------------------------------------------------------------------------------------

function skillView(overrides: Partial<SkillView> = {}): SkillView {
  return {
    name: "code-review",
    description: "review a diff for correctness bugs",
    root: 0,
    path: "/repo/.hephaestus/skills/code-review",
    unparsed_keys: [],
    disallowed_tools_present: false,
    ...overrides,
  };
}

function skillSkipped(overrides: Partial<SkillSkippedView> = {}): SkillSkippedView {
  return { name: "broken-skill", root: 0, path: "/repo/.hephaestus/skills/broken-skill", reason: "missing frontmatter name", ...overrides };
}

function scannedRoot(overrides: Partial<ScannedRootView> = {}): ScannedRootView {
  return { root: 0, path: "/repo/.hephaestus/skills", exists: true, truncated: false, ...overrides };
}

describe("open_skill_menu (skills.md §10.2, skills-plan.md Task 16)", () => {
  it("sends skill/list on the ordinary slot and installs the pendingIntent", () => {
    const [state, effects] = update(readyState(), { type: "open_skill_menu" });
    expect(effects).toEqual([{ type: "send_request", body: { method: "skill/list", params: { session: sessionId("s1") } } }]);
    expect(state.pendingIntent).toEqual({ kind: "awaiting_skills" });
  });

  it("issues exactly ONE skill/list per dispatched open, never a second while the first is still in flight", () => {
    const [afterFirstOpen] = update(readyState(), { type: "open_skill_menu" });
    // The menu is dispatched a SECOND time before the first reply lands (mirroring a human
    // reopening the popover quickly) -- `isOrdinarySlotBusy` refuses it, so only the first open
    // ever put a request on the wire.
    const [state, effects] = update(afterFirstOpen, { type: "open_skill_menu" });
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toEqual({ kind: "awaiting_skills" });
    expect(state.chat.items().some((i) => i.kind === "notice" && i.text.includes("already in flight"))).toBe(true);
  });

  it("is a no-op with no session yet", () => {
    const [state, effects] = update(initialState(), { type: "open_skill_menu" });
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toBeNull();
  });

  it("a skills reply populates state.skills (listed, skipped, roots, both digests) and clears pendingIntent", () => {
    const awaiting: AppState = { ...readyState(), pendingIntent: { kind: "awaiting_skills" } };
    const [state, effects] = update(awaiting, {
      type: "rpc_reply",
      outcome: {
        ok: true,
        value: {
          type: "skills",
          listed: [skillView()],
          skipped: [skillSkipped()],
          roots: [scannedRoot()],
          catalog_digest_at_session_start: "digest-a",
          catalog_digest_now: "digest-a",
        },
      },
    });
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toBeNull();
    expect(state.skills).toEqual({
      listed: [skillView()],
      skipped: [skillSkipped()],
      roots: [scannedRoot()],
      catalogDigestAtSessionStart: "digest-a",
      catalogDigestNow: "digest-a",
    });
  });

  it("a re-open after the catalog changed reports the two digests apart -- the UI's own callout condition", () => {
    const awaiting: AppState = { ...readyState(), pendingIntent: { kind: "awaiting_skills" } };
    const [state] = update(awaiting, {
      type: "rpc_reply",
      outcome: {
        ok: true,
        value: {
          type: "skills",
          listed: [skillView(), skillView({ name: "release-notes", path: "/repo/.hephaestus/skills/release-notes" })],
          skipped: [],
          roots: [scannedRoot()],
          catalog_digest_at_session_start: "old-digest",
          catalog_digest_now: "new-digest",
        },
      },
    });
    expect(state.skills?.catalogDigestAtSessionStart).toBe("old-digest");
    expect(state.skills?.catalogDigestNow).toBe("new-digest");
    expect(state.skills?.catalogDigestAtSessionStart).not.toBe(state.skills?.catalogDigestNow);
  });

  it("a reply of the wrong shape (not skills) is a defensive no-op, same as every other PendingIntent arm", () => {
    const awaiting: AppState = { ...readyState(), pendingIntent: { kind: "awaiting_skills" } };
    const [state] = update(awaiting, { type: "rpc_reply", outcome: { ok: true, value: { type: "sessions", sessions: [] } } });
    expect(state.pendingIntent).toEqual({ kind: "awaiting_skills" });
    expect(state.skills).toBeNull();
  });

  it("an RpcError reply renders the generic chat error and clears pendingIntent, leaving skills untouched", () => {
    const awaiting: AppState = { ...readyState(), pendingIntent: { kind: "awaiting_skills" } };
    const error: RpcError = { code: -32600, message: "bad frame", data: null };
    const [state] = update(awaiting, { type: "rpc_reply", outcome: { ok: false, error } });
    expect(state.pendingIntent).toBeNull();
    expect(state.skills).toBeNull();
    expect(state.chat.items().some((i) => i.kind === "error")).toBe(true);
  });

  it("a session switch clears a previously-populated catalog -- a stale roster must not populate the new session's menu", () => {
    const withCatalog: AppState = {
      ...readyState(),
      skills: { listed: [skillView()], skipped: [], roots: [scannedRoot()], catalogDigestAtSessionStart: "d", catalogDigestNow: "d" },
    };
    const summary: SessionSummary = {
      id: sessionId("s2"),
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
      // ui-mac-native-plan.md T1: `SessionSummary.title`, `null` by default (see `readyState()`).
      title: null,
      // permission-modes-plan.md Task 5/8 (permission-modes.md §5.2, Ruling P7): `null` is the
      // honest default here too, the same "not measured by this fixture" shape
      // `context_window`'s own default already uses.
      mode: null,
    };
    const [state] = update(withCatalog, { type: "switch_session", target: sessionId("s2") });
    // The switch chain's first step is an unsubscribe; drive it through to installation the same
    // way the switch/model describe blocks elsewhere in this file do, via the two-reply chain.
    const [afterUnsub] = update(state, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "unsubscribed", session: sessionId("s1") } },
    });
    const [afterResume] = update(afterUnsub, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "session_resumed", summary, repaired: [] } },
    });
    expect(afterResume.skills).toBeNull();
  });
});

// ---------------------------------------------------------------------------------------
// `submit_skill` (skills.md §7.1/§7.2, §10.1, skills-plan.md Task 16): `/skill <name> [args]`,
// or its `/<name>` sugar, already resolved by `ui/App.tsx`'s `resolveSlashLine` before this
// event is ever dispatched -- `turn/submit` with EMPTY content and one `SkillInvocation`.
// ---------------------------------------------------------------------------------------

describe("submit_skill", () => {
  it("sends turn/submit with empty content and one SkillInvocation, and marks the turn running", () => {
    const [state, effects] = update(readyState(), { type: "submit_skill", name: "code-review", arguments: "src/auth.rs" });
    expect(effects).toEqual([
      {
        type: "send_request",
        body: {
          method: "turn/submit",
          params: { session: sessionId("s1"), content: [], skills: [{ name: "code-review", arguments: "src/auth.rs" }], effort: null },
        },
      },
    ]);
    expect(state.turn).toBe("running");
  });

  it("carries null arguments through verbatim when none were given", () => {
    const [, effects] = update(readyState(), { type: "submit_skill", name: "release-notes", arguments: null });
    expect(effects).toEqual([
      {
        type: "send_request",
        body: {
          method: "turn/submit",
          params: { session: sessionId("s1"), content: [], skills: [{ name: "release-notes", arguments: null }], effort: null },
        },
      },
    ]);
  });

  it("pushes NO pending echo -- there is no human text to locally echo (crates/tui/src/app.rs's own submit_skill, ported)", () => {
    const [state] = update(readyState(), { type: "submit_skill", name: "code-review", arguments: null });
    expect(state.chat.items().some((i) => i.kind === "user")).toBe(false);
  });

  it("refuses while the ordinary slot is busy, without sending turn/submit", () => {
    const busy: AppState = { ...readyState(), turn: "running" };
    const [state, effects] = update(busy, { type: "submit_skill", name: "code-review", arguments: null });
    expect(effects).toEqual([]);
    expect(state.chat.items().some((i) => i.kind === "notice" && i.text.includes("already in flight"))).toBe(true);
  });

  it("is refused, not sent, with no session yet", () => {
    const [state, effects] = update(initialState(), { type: "submit_skill", name: "code-review", arguments: null });
    expect(effects).toEqual([]);
    expect(state.turn).toBe("idle");
  });

  it("is refused when disconnected", () => {
    const disconnected: AppState = { ...readyState(), connection: { type: "reconnecting", attempt: 1, retryInSeconds: 2 } };
    const [state, effects] = update(disconnected, { type: "submit_skill", name: "code-review", arguments: null });
    expect(effects).toEqual([]);
    expect(state.chat.items().some((i) => i.kind === "notice" && i.text.includes("not connected"))).toBe(true);
  });
});

// ---------------------------------------------------------------------------------------
// The late-`skill/list`-response race: the composer's own `/` menu opens (and its `skill/list`
// refetches, skills.md §10.2's "refresh on each open") the INSTANT a `/`-prefixed draft exists
// at all, so a human typing a full `/skill name args` line and pressing Enter can reach
// `submit_skill` while that refresh's own reply is still in flight (`pendingIntent.kind ===
// "awaiting_skills"`) -- the SAME ordinary slot (Global Constraint 7) the submission also needs.
// Before this fix, that raced `submit_skill` against `isOrdinarySlotBusy` and lost: refused with
// a silent `notice` (not an `error`), no `turn/submit` ever sent, the human's Enter swallowed
// with no obvious feedback. `case "submit_skill"`'s own `queuedSkillSubmit` doc, and
// `web/tests/e2e/skills.spec.ts`'s header doc, both point at this describe block as the
// regression coverage for exactly that race -- no DOM/Composer renderer exists to reproduce the
// keystrokes themselves here (this codebase's own pure-logic-only test style, `SkillMenu.test.ts`
// alongside it), so this drives the two reducer events a fast Enter produces, in order:
// `open_skill_menu` (still outstanding) then `submit_skill`, exactly as `ui/Composer.tsx`'s own
// effect and `ui/App.tsx`'s own `handleSubmit` would dispatch them.
// ---------------------------------------------------------------------------------------

describe("submit_skill deferred behind an in-flight awaiting_skills catalog refresh (the late skill/list-response race)", () => {
  it("defers rather than refuses: no turn/submit yet, no notice, the invocation remembered", () => {
    const [afterOpen] = update(readyState(), { type: "open_skill_menu" });
    expect(afterOpen.pendingIntent).toEqual({ kind: "awaiting_skills" });

    const [state, effects] = update(afterOpen, { type: "submit_skill", name: "code-review", arguments: "src/auth.rs" });
    expect(effects).toEqual([]);
    expect(state.turn).toBe("idle");
    expect(state.chat.items()).toHaveLength(0);
    expect(state.queuedSkillSubmit).toEqual({ name: "code-review", arguments: "src/auth.rs" });
  });

  it("the awaiting_skills reply retries the deferred submission byte-identically: turn/submit sent, turn running, catalog populated, queue cleared", () => {
    const [afterOpen] = update(readyState(), { type: "open_skill_menu" });
    const [afterDefer] = update(afterOpen, { type: "submit_skill", name: "code-review", arguments: "src/auth.rs" });

    const [state, effects] = update(afterDefer, {
      type: "rpc_reply",
      outcome: {
        ok: true,
        value: {
          type: "skills",
          listed: [skillView()],
          skipped: [],
          roots: [scannedRoot()],
          catalog_digest_at_session_start: "digest-a",
          catalog_digest_now: "digest-a",
        },
      },
    });

    expect(effects).toEqual([
      {
        type: "send_request",
        body: {
          method: "turn/submit",
          params: { session: sessionId("s1"), content: [], skills: [{ name: "code-review", arguments: "src/auth.rs" }], effort: null },
        },
      },
    ]);
    expect(state.turn).toBe("running");
    expect(state.pendingIntent).toBeNull();
    expect(state.queuedSkillSubmit).toBeNull();
    // The catalog refresh's own reply still lands normally -- the retry is an ADDITION to
    // `advanceIntent`'s existing `awaiting_skills` handling, not a replacement of it.
    expect(state.skills?.listed).toEqual([skillView()]);
  });

  it("a second /skill line reaching Enter before the first deferred one is even sent is refused, never silently replacing it", () => {
    const [afterOpen] = update(readyState(), { type: "open_skill_menu" });
    const [afterFirstDefer] = update(afterOpen, { type: "submit_skill", name: "code-review", arguments: null });

    const [state, effects] = update(afterFirstDefer, { type: "submit_skill", name: "release-notes", arguments: null });
    expect(effects).toEqual([]);
    expect(state.queuedSkillSubmit).toEqual({ name: "code-review", arguments: null });
    expect(state.chat.items().some((i) => i.kind === "notice" && i.text.includes("already queued"))).toBe(true);
  });

  it("does not defer when the slot is busy for a DIFFERENT reason (a running turn) -- refused outright, unchanged", () => {
    const busy: AppState = { ...readyState(), turn: "running", pendingIntent: { kind: "awaiting_skills" } };
    const [state, effects] = update(busy, { type: "submit_skill", name: "code-review", arguments: null });
    expect(effects).toEqual([]);
    expect(state.queuedSkillSubmit).toBeNull();
    expect(state.chat.items().some((i) => i.kind === "notice" && i.text.includes("already in flight"))).toBe(true);
  });

  it("a deferred submission is refused (not silently dropped) if a bystander's turn started before the catalog reply arrived", () => {
    const [afterOpen] = update(readyState(), { type: "open_skill_menu" });
    const [afterDefer] = update(afterOpen, { type: "submit_skill", name: "code-review", arguments: null });
    // A bystander turn started on the same session while the catalog refresh was still in
    // flight -- `turnBySession` (F9's own bystander flag, now per-session), not this client's
    // own `turn` field.
    const raced: AppState = { ...afterDefer, turnBySession: new Map([[sessionId("s1"), { running: true, since: null, liveDetachedChildren: 0 }]]) };

    const [state, effects] = update(raced, {
      type: "rpc_reply",
      outcome: {
        ok: true,
        value: {
          type: "skills",
          listed: [skillView()],
          skipped: [],
          roots: [scannedRoot()],
          catalog_digest_at_session_start: "digest-a",
          catalog_digest_now: "digest-a",
        },
      },
    });
    expect(effects).toEqual([]);
    expect(state.queuedSkillSubmit).toBeNull();
    expect(state.chat.items().some((i) => i.kind === "notice" && i.text.includes("already in flight"))).toBe(true);
  });

  it("transport loss clears a deferred submission and renders an honest notice -- it has no pending echo of its own to fail", () => {
    const [afterOpen] = update(readyState(), { type: "open_skill_menu" });
    const [afterDefer] = update(afterOpen, { type: "submit_skill", name: "code-review", arguments: null });

    const [state] = update(afterDefer, { type: "connection_status", status: { type: "reconnecting", attempt: 1, retryInSeconds: 2 } });
    expect(state.queuedSkillSubmit).toBeNull();
    expect(
      state.chat.items().some((i) => i.kind === "warning" && i.text.includes("skill invocation could be sent")),
    ).toBe(true);
  });
});

// ---------------------------------------------------------------------------------------
// `export_session_log` / `awaiting_log_export` (observability.md §4.7, observability-plan.md
// Task 5): the trace pane's `Session log ⤓` button's own paging chain, modelled on
// `fetch_turn_diff`'s request chain -- request, append page, request next, emit `download_text`
// on the last page and never before.
// ---------------------------------------------------------------------------------------

describe("export_session_log (observability.md §4.7, observability-plan.md Task 5)", () => {
  it("sends log/events from Seq(0) at LOG_EXPORT_PAGE_SIZE, and installs the pendingIntent", () => {
    const [state, effects] = update(readyState(), { type: "export_session_log" });
    expect(effects).toEqual([
      {
        type: "send_request",
        body: { method: "log/events", params: { session: sessionId("s1"), from_seq: 0, limit: LOG_EXPORT_PAGE_SIZE, kinds: null } },
      },
    ]);
    expect(state.pendingIntent).toEqual({
      kind: "awaiting_log_export",
      session: sessionId("s1"),
      fromSeq: 0,
      buffer: "",
      count: 0,
      page: 1,
      pageLimit: LOG_EXPORT_PAGE_SIZE,
    });
  });

  it("refuses while the ordinary slot is busy (a turn running), without sending log/events", () => {
    const busy: AppState = { ...readyState(), turn: "running" };
    const [state, effects] = update(busy, { type: "export_session_log" });
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toBeNull();
    expect(state.chat.items().some((i) => i.kind === "notice" && i.text.includes("already in flight"))).toBe(true);
  });

  it("is a no-op with no session yet", () => {
    const [state, effects] = update(initialState(), { type: "export_session_log" });
    expect(effects).toEqual([]);
    expect(state.pendingIntent).toBeNull();
  });

  it("a short page (fewer events than the page limit) is the last one: emits exactly one download_text and clears pendingIntent, no further request", () => {
    const awaiting: AppState = {
      ...readyState(),
      pendingIntent: { kind: "awaiting_log_export", session: sessionId("s1"), fromSeq: 0 as never, buffer: "", count: 0, page: 1, pageLimit: 500 },
    };
    const events: Event[] = [preambleEvent(0), preambleEvent(1)];
    const [state, effects] = update(awaiting, { type: "rpc_reply", outcome: { ok: true, value: { type: "events", events, next_seq: 2 as never } } });
    expect(effects).toEqual([
      {
        type: "download_text",
        filename: "hephaestus-s1-log.jsonl",
        mimeType: "application/x-ndjson",
        text: `${JSON.stringify(events[0])}\n${JSON.stringify(events[1])}\n`,
      },
    ]);
    expect(state.pendingIntent).toBeNull();
  });

  it("a full page (exactly the page limit) is NOT the last one: requests the next page from the seq after the last event returned, emits no download_text yet", () => {
    const awaiting: AppState = {
      ...readyState(),
      pendingIntent: { kind: "awaiting_log_export", session: sessionId("s1"), fromSeq: 0 as never, buffer: "", count: 0, page: 1, pageLimit: 2 },
    };
    const events: Event[] = [preambleEvent(0), preambleEvent(1)];
    const [state, effects] = update(awaiting, { type: "rpc_reply", outcome: { ok: true, value: { type: "events", events, next_seq: 2 as never } } });
    expect(effects).toEqual([
      { type: "send_request", body: { method: "log/events", params: { session: sessionId("s1"), from_seq: 2, limit: 2, kinds: null } } },
    ]);
    expect(state.pendingIntent).toEqual({
      kind: "awaiting_log_export",
      session: sessionId("s1"),
      fromSeq: 2,
      buffer: `${JSON.stringify(events[0])}\n${JSON.stringify(events[1])}\n`,
      count: 2,
      page: 2,
      pageLimit: 2,
    });
  });

  it("a second page shorter than the limit finishes the loop: download_text carries BOTH pages' events, in order, and none before this reply", () => {
    const firstPage: Event[] = [preambleEvent(0), preambleEvent(1)];
    const midway: AppState = {
      ...readyState(),
      pendingIntent: {
        kind: "awaiting_log_export",
        session: sessionId("s1"),
        fromSeq: 2 as never,
        buffer: `${JSON.stringify(firstPage[0])}\n${JSON.stringify(firstPage[1])}\n`,
        count: 2,
        page: 2,
        pageLimit: 2,
      },
    };
    const secondPage: Event[] = [preambleEvent(2)];
    const [state, effects] = update(midway, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "events", events: secondPage, next_seq: 3 as never } },
    });
    expect(effects).toEqual([
      {
        type: "download_text",
        filename: "hephaestus-s1-log.jsonl",
        mimeType: "application/x-ndjson",
        text: `${JSON.stringify(firstPage[0])}\n${JSON.stringify(firstPage[1])}\n${JSON.stringify(secondPage[0])}\n`,
      },
    ]);
    expect(state.pendingIntent).toBeNull();
  });

  it("an empty final page (the log's own length is an exact multiple of the page size) still finishes the loop with one download_text", () => {
    const awaiting: AppState = {
      ...readyState(),
      pendingIntent: { kind: "awaiting_log_export", session: sessionId("s1"), fromSeq: 2 as never, buffer: "some-buffer\n", count: 2, page: 2, pageLimit: 2 },
    };
    const [state, effects] = update(awaiting, {
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "events", events: [], next_seq: 2 as never } },
    });
    expect(effects).toEqual([
      { type: "download_text", filename: "hephaestus-s1-log.jsonl", mimeType: "application/x-ndjson", text: "some-buffer\n" },
    ]);
    expect(state.pendingIntent).toBeNull();
  });

  it("a reply of the wrong shape (not events) is a defensive no-op, same as every other PendingIntent arm", () => {
    const awaiting: AppState = {
      ...readyState(),
      pendingIntent: { kind: "awaiting_log_export", session: sessionId("s1"), fromSeq: 0 as never, buffer: "", count: 0, page: 1, pageLimit: 500 },
    };
    const [state] = update(awaiting, { type: "rpc_reply", outcome: { ok: true, value: { type: "sessions", sessions: [] } } });
    expect(state.pendingIntent).toEqual({
      kind: "awaiting_log_export",
      session: sessionId("s1"),
      fromSeq: 0,
      buffer: "",
      count: 0,
      page: 1,
      pageLimit: 500,
    });
  });

  it("an RpcError reply renders the generic chat error, clears pendingIntent, and emits no download_text -- the partial buffer is dropped, exactly as §4.7's own inherited-cost note requires", () => {
    const awaiting: AppState = {
      ...readyState(),
      pendingIntent: {
        kind: "awaiting_log_export",
        session: sessionId("s1"),
        fromSeq: 2 as never,
        buffer: "a-partial-page\n",
        count: 2,
        page: 2,
        pageLimit: 2,
      },
    };
    const error: RpcError = { code: -32600, message: "bad frame", data: null };
    const [state, effects] = update(awaiting, { type: "rpc_reply", outcome: { ok: false, error } });
    expect(state.pendingIntent).toBeNull();
    expect(state.chat.items().some((i) => i.kind === "error")).toBe(true);
    expect(effects.some((e) => e.type === "download_text")).toBe(false);
  });
});

// =========================================================================================
// The ask_user spec (2026-10-06): the question card's runtime half. `question/request` queues a
// question, `question/resolved` removes it, `question_answer`/`question_dismiss` send
// `question/respond` on the CONTROL path, and a refusal keeps the card up with the server's words.
// =========================================================================================

describe("question_request / question_resolved_notification", () => {
  const asked = { type: "question_request", question: 3 as QuestionId, session: sessionId("s1"), questions: [questionPrompt()] } as const;

  it("queues the question under its id and session, not sending and with no refusal", () => {
    const [state, effects] = update(readyState(), asked);
    expect(effects).toEqual([]);
    expect(state.questions).toEqual([{ question: 3, session: "s1", questions: [questionPrompt()], sending: false, error: null }]);
  });

  it("the same id twice leaves ONE entry: the server re-sends a pending request to a late subscriber", () => {
    const [once] = update(readyState(), asked);
    const [twice] = update(once, asked);
    expect(twice.questions).toHaveLength(1);
  });

  it("a second question queues behind the first, oldest first", () => {
    const [first] = update(readyState(), asked);
    const [second] = update(first, { ...asked, question: 4 as QuestionId, questions: [questionPrompt({ question: "And the cache?" })] });
    expect(second.questions.map((pending) => pending.question)).toEqual([3, 4]);
    expect(questionsForActiveSession(second).map((pending) => pending.question)).toEqual([3, 4]);
  });

  it("only the session on screen's questions are its own: another session's stays queued but is not shown", () => {
    const [other] = update(readyState(), { ...asked, session: sessionId("s2") });
    expect(other.questions).toHaveLength(1);
    expect(questionsForActiveSession(other)).toEqual([]);
    expect(sessionStatus(other)).toBe("ready");
  });

  it("no session on screen yet means no question is shown, whatever is queued", () => {
    const [queued] = update(initialState(), asked);
    expect(queued.questions).toHaveLength(1);
    expect(questionsForActiveSession(queued)).toEqual([]);
  });

  it("question/resolved removes exactly the matching id", () => {
    const [first] = update(readyState(), asked);
    const [both] = update(first, { ...asked, question: 4 as QuestionId });
    const [after, effects] = update(both, { type: "question_resolved_notification", question: 3 as QuestionId, session: sessionId("s1") });
    expect(effects).toEqual([]);
    expect(after.questions.map((pending) => pending.question)).toEqual([4]);
  });

  it("question/resolved for an id this client never held is a silent no-op", () => {
    const [queued] = update(readyState(), asked);
    const [after] = update(queued, { type: "question_resolved_notification", question: 99 as QuestionId, session: sessionId("s1") });
    expect(after.questions).toEqual(queued.questions);
    expect(after.chat.items().some((item) => item.kind === "notice")).toBe(false);
  });

  it("the card that was on screen going away under the person says so in the transcript", () => {
    const [queued] = update(readyState(), asked);
    const [after] = update(queued, { type: "question_resolved_notification", question: 3 as QuestionId, session: sessionId("s1") });
    expect(after.questions).toEqual([]);
    const said = after.chat.items().map((item) => (item.kind === "notice" ? item.text : "")).join(" ");
    expect(said).toContain("this question was closed");
  });

  it("a question that was NOT on screen going away says nothing: the person never saw it", () => {
    const [queued] = update(readyState(), { ...asked, session: sessionId("s2") });
    const [after] = update(queued, { type: "question_resolved_notification", question: 3 as QuestionId, session: sessionId("s2") });
    expect(after.questions).toEqual([]);
    expect(after.chat.items().some((item) => item.kind === "notice")).toBe(false);
  });

  it("the question's own answer being recorded is not news: no notice when this client had already sent it", () => {
    const [queued] = update(readyState(), asked);
    const [sent] = update(queued, { type: "question_answer", question: 3 as QuestionId, answers: [{ selected: ["SQLite"], text: null }] });
    const [after] = update(sent, { type: "question_resolved_notification", question: 3 as QuestionId, session: sessionId("s1") });
    expect(after.questions).toEqual([]);
    expect(after.chat.items().some((item) => item.kind === "notice")).toBe(false);
  });

  it("an approval is shown first: a question behind it going away is not the card on screen", () => {
    const withApproval: AppState = {
      ...readyState(),
      connected: connectedWithControls(),
      approvals: [{ approval: 0 as ApprovalId, session: sessionId("s1"), prompt: approvalPrompt() }],
    };
    const [queued] = update(withApproval, asked);
    const [after] = update(queued, { type: "question_resolved_notification", question: 3 as QuestionId, session: sessionId("s1") });
    expect(after.chat.items().some((item) => item.kind === "notice")).toBe(false);
  });
});

describe("question_answer / question_dismiss (the CONTROL path, off the slot)", () => {
  const answers: QuestionAnswer[] = [{ selected: ["Postgres"], text: null }];

  function asking(): AppState {
    const [state] = update(readyState(), { type: "question_request", question: 3 as QuestionId, session: sessionId("s1"), questions: [questionPrompt()] });
    return state;
  }

  it("an answer goes out as question/respond on send_control and marks the question sending, still queued", () => {
    const [state, effects] = update({ ...asking(), turn: "running" }, { type: "question_answer", question: 3 as QuestionId, answers });
    expect(effects).toEqual([{ type: "send_control", body: { method: "question/respond", params: { question: 3, answers } } }]);
    expect(state.questions).toHaveLength(1);
    expect(state.questions[0]).toMatchObject({ sending: true, error: null });
    expect(state.turn).toBe("running"); // the ordinary slot is untouched: a control frame has none to be busy.
  });

  it("a dismissal is the same request with `answers: null`", () => {
    const [state, effects] = update(asking(), { type: "question_dismiss", question: 3 as QuestionId });
    expect(effects).toEqual([{ type: "send_control", body: { method: "question/respond", params: { question: 3, answers: null } } }]);
    expect(state.questions[0]?.sending).toBe(true);
  });

  it("a second answer while the first is out sends nothing: one click, one answer", () => {
    const [sending] = update(asking(), { type: "question_answer", question: 3 as QuestionId, answers });
    const [, again] = update(sending, { type: "question_answer", question: 3 as QuestionId, answers });
    expect(again).toEqual([]);
    const [, dismissed] = update(sending, { type: "question_dismiss", question: 3 as QuestionId });
    expect(dismissed).toEqual([]);
  });

  it("answering an id that is not queued sends nothing", () => {
    const [, effects] = update(asking(), { type: "question_answer", question: 99 as QuestionId, answers });
    expect(effects).toEqual([]);
    const [, dismissEffects] = update(readyState(), { type: "question_dismiss", question: 3 as QuestionId });
    expect(dismissEffects).toEqual([]);
  });

  it("the recorded reply changes nothing: the question leaves with question/resolved, not with the reply", () => {
    const [sending] = update(asking(), { type: "question_answer", question: 3 as QuestionId, answers });
    const [after] = update(sending, { type: "control_reply", method: "question/respond", outcome: { ok: true, value: { type: "question_recorded", question: 3 as QuestionId } } });
    expect(after.questions).toEqual(sending.questions);
    const [resolved] = update(after, { type: "question_resolved_notification", question: 3 as QuestionId, session: sessionId("s1") });
    expect(resolved.questions).toEqual([]);
  });

  it("bad answers (-32602) keep the card, show the server's words on it, and take input again", () => {
    const [sending] = update(asking(), { type: "question_answer", question: 3 as QuestionId, answers });
    const error: RpcError = { code: -32602, message: "question/respond: answer 1 names no offered option \"Mongo\"", data: null };
    const [after] = update(sending, { type: "control_reply", method: "question/respond", outcome: { ok: false, error } });
    expect(after.questions).toHaveLength(1);
    expect(after.questions[0]).toMatchObject({ question: 3, sending: false, error: error.message });
    // ...and the person can answer again: the error clears as the retry goes out.
    const [retried, effects] = update(after, { type: "question_answer", question: 3 as QuestionId, answers });
    expect(effects).toHaveLength(1);
    expect(retried.questions[0]).toMatchObject({ sending: true, error: null });
  });

  it("an id the server no longer knows (-32007) drops the card and says the answer was not used", () => {
    const [sending] = update(asking(), { type: "question_answer", question: 3 as QuestionId, answers });
    const error: RpcError = { code: -32007, message: "unknown question 3", data: { kind: "question", question: 3 as QuestionId } };
    const [after] = update(sending, { type: "control_reply", method: "question/respond", outcome: { ok: false, error } });
    expect(after.questions).toEqual([]);
    const said = after.chat.items().map((item) => (item.kind === "notice" ? item.text : "")).join(" ");
    expect(said).toContain("was not used");
  });

  it("a refusal with nothing outstanding to attach it to changes nothing", () => {
    const error: RpcError = { code: -32602, message: "question/respond: nope", data: null };
    const [after] = update(asking(), { type: "control_reply", method: "question/respond", outcome: { ok: false, error } });
    expect(after.questions[0]).toMatchObject({ sending: false, error: null });
  });
});

describe("a dropped connection and the question queue", () => {
  it("transport loss closes the queue, and the server's re-send on reattach brings the question back", () => {
    const [queued] = update(readyState(), { type: "question_request", question: 3 as QuestionId, session: sessionId("s1"), questions: [questionPrompt()] });
    const connectedState: AppState = { ...queued, connection: { type: "connected" } };
    const [lost] = update(connectedState, { type: "connection_status", status: { type: "reconnecting", attempt: 1, retryInSeconds: 3 } });
    expect(lost.questions).toEqual([]);
    expect(questionsForActiveSession(lost)).toEqual([]);

    const [back] = update(lost, { type: "question_request", question: 3 as QuestionId, session: sessionId("s1"), questions: [questionPrompt()] });
    expect(back.questions).toHaveLength(1);
    expect(back.questions[0]).toMatchObject({ question: 3, sending: false, error: null });
  });
});

describe("local model and snapshot actions", () => {
  const session = sessionId("s1");
  const warm = (unload = false, id = session): AppEvent => ({
    type: "local_action", body: { method: "models/warm", params: { session: id, unload } },
  });
  const comparison: AppEvent = { type: "local_action", body: { method: "turn/compare", params: {
    session, turn: 1 as never, command: "cargo test", path: "tests/check.rs", test: "examples",
  } } };

  it("sends one request at a time and requires ownership to request a release", () => {
    const state = readyState();
    expect(update(state, warm(true))).toEqual([state, []]);
    expect(update(state, warm(false, sessionId("other")))).toEqual([state, []]);
    const [loading, effects] = update(state, warm());
    expect(effects).toHaveLength(1);
    expect(loading.warmth?.pending).toBe(true);
    expect(update(loading, comparison)).toEqual([loading, []]);
    expect(update(loading, warm())).toEqual([loading, []]);
    const [loaded] = update(loading, { type: "control_reply", method: "models/warm",
      outcome: { ok: true, value: { type: "model_warmth", session, loaded: true, warmed: true } } });
    expect(loaded.warmth?.warmed).toBe(true);
    expect(update(loaded, warm(true))[1]).toHaveLength(1);
  });

  it("clears in-flight state after a disconnect and ignores late success", () => {
    const [loading] = update(readyState(), warm());
    const [lost] = update(loading, { type: "connection_status", status: { type: "connecting" } });
    expect(lost.warmth).toBeNull();
    const [late] = update(lost, { type: "control_reply", method: "models/warm",
      outcome: { ok: true, value: { type: "model_warmth", session, loaded: true, warmed: true } } });
    expect(late.warmth).toBeNull();
  });

  it("refuses inconsistent or mismatched success replies", () => {
    const [loading] = update(readyState(), warm());
    const [failed] = update(loading, { type: "control_reply", method: "models/warm",
      outcome: { ok: true, value: { type: "model_warmth", session, loaded: false, warmed: true } } });
    expect(failed.warmth).toMatchObject({ pending: false, warmed: false, message: "Could not confirm model state." });
    const [checking] = update(failed, comparison);
    const [wrong] = update(checking, { type: "control_reply", method: "turn/compare",
      outcome: { ok: true, value: { type: "test_comparison", session, turn: 2 as never, caught: true,
        detail: "unrelated", before: "wrong", after: "wrong" } } });
    expect(wrong.comparison).toMatchObject({ pending: false, caught: false, before: "", after: "" });
  });
});

describe("Trace request history", () => {
  const marker: Event = {
    ...approvalDecidedEvent("c", "deny", 2),
    body: {journal: {type: "request_started", step: {turn: 1 as never, step:0},
      model: "qwen", prefix_digest: "recorded", params_digest: "settings"}},
  };
  function opened() {
    const ready = readyState();
    ready.trace.pushEvent(marker);
    return update(ready,{type:"inspect_request",seq:marker.seq})[0];
  }
  function reply(events: Event[]): AppEvent {
    return {type:"rpc_reply",outcome:{ok:true,value:{type:"events",events,next_seq:3 as never}}};
  }
  it("refuses gaps and cross-session records instead of showing plausible partial input", () => {
    for (const events of [[marker],[{...marker, session:sessionId("elsewhere"),seq:0 as never}]]) {
      const [state,effects] = update(opened(), reply(events));
      expect(state.inspected?.view).toBeNull();
      expect(state.inspected?.error).toContain("Incomplete history");
      expect(state.pendingIntent).toBeNull();
      expect(effects).toEqual([]);
    }
  });
  it("drops a late page after dismissal without issuing another read", () => {
    const [dismissed] = update(opened(), {type:"dismiss_context"});
    const [state,effects] = update(dismissed,reply([{...marker,seq:0 as never}]));
    expect(state.inspected).toBeNull();
    expect(state.pendingIntent).toBeNull();
    expect(effects).toEqual([]);
  });
});
