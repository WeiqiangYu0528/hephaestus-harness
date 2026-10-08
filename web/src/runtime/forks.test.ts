// Fork and rewind (the T1c brief, 2026-10-06): `session/fork` and `workspace/undoRestore` on the
// ordinary slot, the new session switched to exactly as after `session/create`, the restore the
// daemon reported kept in this tab's memory for the banner above the fork's composer, and the text
// of the message the fork was cut before kept for its composer. Driven through the real reducer
// (`update`) with canned replies, no socket and no DOM (Global Constraint 13), the way
// `rememberedApprovals.test.ts` drives its own section; the first half pins the pure folds in
// `runtime/forks.ts` those cases are made of.
import { describe, expect, it } from "vitest";

import type { Connected } from "./connection";
import {
  FORK_BUSY,
  FORK_NOT_CONNECTED,
  NO_SNAPSHOT_SENTENCE,
  UNEXPECTED_FORK_REPLY,
  findRestore,
  forkFailureText,
  forksAfterFork,
  forksAfterTransportLoss,
  forksAfterUndoReply,
  forksWithDialogError,
  forksWithRestoreError,
  forksWithoutRestore,
  humanTextOfTurn,
  initialForks,
} from "./forks";
import type { ForkState } from "./forks";
import type { AppEvent, AppState, Effect } from "./reducer";
import { forkRunning, initialState, isOrdinarySlotBusy, restoreBusy, update } from "./reducer";
import type { Outcome } from "./slot";
import type { ChatItem } from "../projection/chat";
import type { ErrorData } from "../wire/generated/ErrorData";
import type { Event } from "../wire/generated/Event";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";
import type { RestoreSummary } from "../wire/generated/RestoreSummary";
import type { RpcError } from "../wire/generated/RpcError";
import type { SessionId } from "../wire/generated/SessionId";
import type { SessionSummary } from "../wire/generated/SessionSummary";
import type { TurnId } from "../wire/generated/TurnId";

// ---------------------------------------------------------------------------------------
// Fixtures, local to this file (nothing in this codebase shares test fixtures across files).
// ---------------------------------------------------------------------------------------

const SOURCE = "s1" as SessionId;
const FORK = "s2" as SessionId;

function turnId(value: number): TurnId {
  return value as TurnId;
}

function connectedFixture(): Connected {
  return {
    capabilities: { served: ["models", "sessions", "event_stream", "turn_execution", "diffs"], not_yet_served: [] },
    protocolVersion: 28,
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
    id: SOURCE,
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
    ...overrides,
  };
}

function forkSummary(overrides: Partial<SessionSummary> = {}): SessionSummary {
  return summary({ id: FORK, forked_from: { session: SOURCE, at: 7 as never }, next_seq: 8 as never, updated_at: 5 as never, ...overrides });
}

function restoreSummary(overrides: Partial<RestoreSummary> = {}): RestoreSummary {
  return {
    session: SOURCE,
    label: "restore-1",
    files: [{ path: "src/a.ts", previous_path: null, status: "modified", added: 1, removed: 2 }],
    truncated: false,
    omitted_files: 0,
    ...overrides,
  };
}

function ok(value: Extract<Outcome, { ok: true }>["value"]): Outcome {
  return { ok: true, value };
}

function failure(data: ErrorData | null, message = "refused", code = -32010): Outcome {
  const error: RpcError = { code, message, data };
  return { ok: false, error };
}

function forked(restored: RestoreSummary | null = null, overrides: Partial<SessionSummary> = {}): Outcome {
  return ok({ type: "session_forked", summary: forkSummary(overrides), restored });
}

function restored(summaryOverrides: Partial<RestoreSummary> = {}): Outcome {
  return ok({ type: "workspace_restored", restored: restoreSummary(summaryOverrides) });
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

/** One human `UserMessage` event: the message that opens `turn`, at step 0. */
function humanMessage(turn: number, text: string, seq: number): Event {
  return {
    seq: seq as never,
    session: SOURCE,
    at: seq as never,
    body: {
      surface: {
        type: "user_message",
        step: { turn: turnId(turn), step: 0 },
        slot: 0,
        origin: "human",
        content: [{ type: "text", text }],
      },
    },
  };
}

/** A client past the whole entry sequence, on session `s1`, with two human messages in its
 * transcript (turns 0 and 1) and `s1` as the one on screen. */
function readyRun(): ReturnType<typeof stepper> {
  const run = stepper(initialState());
  run.send({ type: "connection_status", status: { type: "connected" } });
  run.send({ type: "connected", connected: connectedFixture() });
  run.send({ type: "rpc_reply", outcome: ok({ type: "models", models: [model()] }) });
  run.send({ type: "rpc_reply", outcome: ok({ type: "sessions", sessions: [] }) });
  run.send({ type: "rpc_reply", outcome: ok({ type: "session_created", summary: summary() }) });
  run.send({ type: "rpc_reply", outcome: ok({ type: "subscribed", session: SOURCE, from_seq: 0 as never }) });
  run.send({ type: "stream_event", event: humanMessage(0, "first question", 1) });
  run.send({ type: "stream_event", event: humanMessage(1, "second question", 5) });
  expect(run.state().entry.kind).toBe("ready");
  expect(run.state().pendingIntent).toBeNull();
  return run;
}

/** Walks a fork request to its end: the request, the daemon's answer, the unsubscribe of the source
 * and the subscribe to the fork. */
function completeFork(run: ReturnType<typeof stepper>, event: Extract<AppEvent, { type: "fork_session" }>, answer: Outcome): void {
  run.send(event);
  run.send({ type: "rpc_reply", outcome: answer });
  run.send({ type: "rpc_reply", outcome: ok({ type: "unsubscribed", session: SOURCE }) });
  run.send({ type: "rpc_reply", outcome: ok({ type: "subscribed", session: FORK, from_seq: 0 as never }) });
}

/** The session on screen, or `null` before the entry sequence reaches ready. */
function activeSummary(run: ReturnType<typeof stepper>): SessionSummary | null {
  const entry = run.state().entry;
  return entry.kind === "ready" ? entry.summary : null;
}

const FORK_BEFORE_SECOND: Extract<AppEvent, { type: "fork_session" }> = {
  type: "fork_session",
  session: SOURCE,
  before_turn: turnId(1),
  restore_files: false,
};
const REWIND_BEFORE_SECOND: Extract<AppEvent, { type: "fork_session" }> = { ...FORK_BEFORE_SECOND, restore_files: true };

// ---------------------------------------------------------------------------------------
// The pure folds.
// ---------------------------------------------------------------------------------------

describe("forkFailureText -- what the person is told when the daemon refuses", () => {
  it("a rewind refused for a running turn is `another session` whichever session is running: the files are shared", () => {
    const error: RpcError = { code: -32010, message: "x", data: { kind: "turn_in_flight", session: SOURCE } };
    expect(forkFailureText(error, { restoring: true, source: SOURCE })).toBe(
      "Another session is still working. Wait for it to finish, then try again.",
    );
  });

  it("a plain fork refused for its OWN source's turn says `this session`; for another session's, `another`", () => {
    const own: RpcError = { code: -32010, message: "x", data: { kind: "turn_in_flight", session: SOURCE } };
    const other: RpcError = { code: -32010, message: "x", data: { kind: "turn_in_flight", session: "s9" as SessionId } };
    expect(forkFailureText(own, { restoring: false, source: SOURCE })).toBe(
      "This session is still working. Wait for the turn to finish, then try again.",
    );
    expect(forkFailureText(other, { restoring: false, source: SOURCE })).toBe(
      "Another session is still working. Wait for it to finish, then try again.",
    );
  });

  it("no_snapshot says the tooltip's words for a turn nothing was captured for, and its own for a snapshot git has since dropped", () => {
    const missing: RpcError = {
      code: -32011,
      message: "x",
      data: { kind: "no_snapshot", session: SOURCE, turn: turnId(1), reason: { reason: "no_such_turn" } },
    };
    const notCaptured: RpcError = {
      code: -32011,
      message: "x",
      data: { kind: "no_snapshot", session: SOURCE, turn: turnId(1), reason: { reason: "not_captured", status: { status: "no_repository" } } },
    };
    const gone: RpcError = {
      code: -32011,
      message: "x",
      data: { kind: "no_snapshot", session: SOURCE, turn: turnId(1), reason: { reason: "refs_missing" } },
    };
    expect(forkFailureText(missing, { restoring: true, source: SOURCE })).toBe(NO_SNAPSHOT_SENTENCE);
    expect(forkFailureText(notCaptured, { restoring: true, source: SOURCE })).toBe(NO_SNAPSHOT_SENTENCE);
    expect(forkFailureText(gone, { restoring: true, source: SOURCE })).toBe("The saved snapshot for this turn is no longer in the repository.");
  });

  it("anything else is the daemon's own text (a -32602 for a turn the session never had), trimmed; an empty one is a fixed sentence", () => {
    expect(forkFailureText({ code: -32602, message: "  session s1 has no turn 9  ", data: null }, { restoring: false, source: SOURCE })).toBe(
      "session s1 has no turn 9",
    );
    expect(forkFailureText({ code: -32602, message: "   ", data: null }, { restoring: false, source: SOURCE })).toBe("The daemon refused the request.");
  });
});

describe("humanTextOfTurn -- the words the fork's composer is seeded with", () => {
  const user = (text: string, turn: number | undefined): ChatItem => ({
    kind: "user",
    text,
    echo: "confirmed",
    images: [],
    turn: turn === undefined ? undefined : turnId(turn),
  });

  it("is the text of the human message that opened that turn, turn 0 included", () => {
    const items = [user("zero", 0), user("one", 1)];
    expect(humanTextOfTurn(items, turnId(0))).toBe("zero");
    expect(humanTextOfTurn(items, turnId(1))).toBe("one");
  });

  it("is null for a turn the transcript has no message for, and for one with no text (images alone)", () => {
    expect(humanTextOfTurn([user("one", 1)], turnId(4))).toBeNull();
    expect(humanTextOfTurn([user("", 1)], turnId(1))).toBeNull();
    expect(humanTextOfTurn([], turnId(0))).toBeNull();
  });

  it("never reads a steer or an unconfirmed echo, which carry no turn", () => {
    expect(humanTextOfTurn([user("a steer", undefined), { kind: "notice", text: "n" }], turnId(0))).toBeNull();
  });
});

describe("forksAfterFork / forksAfterUndoReply -- the banner's memory", () => {
  it("a rewind makes the restore the new session's banner, not undone, and seeds that session's composer", () => {
    const next = forksAfterFork(initialForks(), FORK, restoreSummary(), "second question");
    expect(next.dialog).toBeNull();
    expect(next.draftSeed).toEqual({ session: FORK, text: "second question" });
    expect(next.restores.get(FORK)).toEqual({ fork: FORK, restore: restoreSummary(), undone: false, error: null });
  });

  it("a plain fork leaves no banner, and a whole-conversation fork no seed", () => {
    const next = forksAfterFork(initialForks(), FORK, null, null);
    expect(next.restores.size).toBe(0);
    expect(next.draftSeed).toBeNull();
  });

  it("an Undo replaces the restore with the one it answered with and flips to undone; the next Redo flips back -- it keeps toggling", () => {
    let forks: ForkState = forksAfterFork(initialForks(), FORK, restoreSummary({ label: "L1" }), null);
    forks = forksAfterUndoReply(forks, FORK, restored({ label: "L2", files: [] }));
    expect(forks.restores.get(FORK)).toMatchObject({ undone: true, restore: { label: "L2", files: [] }, error: null });
    forks = forksAfterUndoReply(forks, FORK, restored({ label: "L3" }));
    expect(forks.restores.get(FORK)).toMatchObject({ undone: false, restore: { label: "L3" }, error: null });
    forks = forksAfterUndoReply(forks, FORK, restored({ label: "L4" }));
    expect(forks.restores.get(FORK)).toMatchObject({ undone: true, restore: { label: "L4" } });
  });

  it("a refused Undo keeps the banner exactly as it was and says why; the next answer clears the sentence", () => {
    const before = forksAfterFork(initialForks(), FORK, restoreSummary({ label: "L1" }), null);
    const refused = forksAfterUndoReply(before, FORK, failure({ kind: "turn_in_flight", session: "s9" as SessionId }));
    expect(refused.restores.get(FORK)).toMatchObject({
      undone: false,
      restore: { label: "L1" },
      error: "Another session is still working. Wait for it to finish, then try again.",
    });
    const answered = forksAfterUndoReply(refused, FORK, restored({ label: "L2" }));
    expect(answered.restores.get(FORK)).toMatchObject({ undone: true, error: null });
  });

  it("an answer that is not a restore is said, not swallowed, and changes nothing else", () => {
    const before = forksAfterFork(initialForks(), FORK, restoreSummary(), null);
    const after = forksAfterUndoReply(before, FORK, ok({ type: "unsubscribed", session: SOURCE }));
    expect(after.restores.get(FORK)).toMatchObject({ undone: false, error: "The daemon answered with something other than a restore." });
  });

  it("a reply for a fork with no banner changes nothing", () => {
    const forks = initialForks();
    expect(forksAfterUndoReply(forks, FORK, restored())).toBe(forks);
  });

  it("findRestore finds the banner by the (session, label) pair a button sends -- and only by the pair", () => {
    const forks = forksAfterFork(initialForks(), FORK, restoreSummary({ label: "L1" }), null);
    expect(findRestore(forks, SOURCE, "L1")?.fork).toBe(FORK);
    expect(findRestore(forks, SOURCE, "L2")).toBeUndefined();
    expect(findRestore(forks, "s9" as SessionId, "L1")).toBeUndefined();
  });

  it("dismissing drops one banner and leaves the others; the error setter ignores a fork with none", () => {
    const one = forksAfterFork(initialForks(), FORK, restoreSummary({ label: "L1" }), null);
    const two = forksAfterFork(one, "s3" as SessionId, restoreSummary({ label: "L9" }), null);
    const dismissed = forksWithoutRestore(two, FORK);
    expect([...dismissed.restores.keys()]).toEqual(["s3"]);
    expect(forksWithoutRestore(dismissed, FORK)).toBe(dismissed);
    expect(forksWithRestoreError(initialForks(), FORK, "x")).toEqual(initialForks());
  });
});

describe("the dialog's own notice, and the connection dropping", () => {
  const open: ForkState = { ...initialForks(), dialog: { session: SOURCE, turn: turnId(1), error: null } };

  it("forksWithDialogError sets and clears the sentence while the dialog is open, and does nothing when it is not", () => {
    expect(forksWithDialogError(open, "boom").dialog?.error).toBe("boom");
    expect(forksWithDialogError(forksWithDialogError(open, "boom"), null).dialog?.error).toBeNull();
    expect(forksWithDialogError(initialForks(), "boom")).toEqual(initialForks());
  });

  it("transport loss during a fork says so in the dialog and drops the composer seed", () => {
    const seeded: ForkState = { ...open, draftSeed: { session: FORK, text: "second question" } };
    const after = forksAfterTransportLoss(seeded, true);
    expect(after.dialog?.error).toBe("The connection dropped before that finished. Try again once you are reconnected.");
    expect(after.draftSeed).toBeNull();
  });

  it("transport loss with no fork in flight leaves an open dialog's sentence alone", () => {
    expect(forksAfterTransportLoss(open, false).dialog?.error).toBeNull();
  });
});

// ---------------------------------------------------------------------------------------
// The reducer.
// ---------------------------------------------------------------------------------------

describe("fork_session -- the request", () => {
  it("sends session/fork with all three members, before_turn as the turn", () => {
    const run = readyRun();
    const effects = run.send(FORK_BEFORE_SECOND);
    expect(effects).toEqual([
      { type: "send_request", body: { method: "session/fork", params: { session: SOURCE, before_turn: 1, restore_files: false } } },
    ]);
    expect(run.state().pendingIntent).toMatchObject({ kind: "awaiting_fork", source: SOURCE, restoring: false, draft: "second question" });
  });

  it("a whole-conversation fork sends before_turn as an explicit null, and has no message to put back", () => {
    const run = readyRun();
    const effects = run.send({ type: "fork_session", session: SOURCE, before_turn: null, restore_files: false });
    expect(effects).toEqual([
      { type: "send_request", body: { method: "session/fork", params: { session: SOURCE, before_turn: null, restore_files: false } } },
    ]);
    expect(run.state().pendingIntent).toMatchObject({ kind: "awaiting_fork", draft: null });
  });

  it("a rewind sends restore_files true, and is `restoring`", () => {
    const run = readyRun();
    const effects = run.send(REWIND_BEFORE_SECOND);
    expect(effects).toEqual([
      { type: "send_request", body: { method: "session/fork", params: { session: SOURCE, before_turn: 1, restore_files: true } } },
    ]);
    expect(run.state().pendingIntent).toMatchObject({ kind: "awaiting_fork", restoring: true });
  });

  it("takes the ordinary slot: forkRunning is true, and a second request is refused rather than queued", () => {
    const run = readyRun();
    run.send(FORK_BEFORE_SECOND);
    expect(forkRunning(run.state())).toBe(true);
    expect(isOrdinarySlotBusy(run.state())).toBe(true);
    expect(run.send(FORK_BEFORE_SECOND)).toEqual([]);
  });

  it("is refused while another request holds the slot: nothing is sent, and a plain fork says so in the transcript", () => {
    const run = readyRun();
    run.send({ type: "compact" });
    expect(run.send(FORK_BEFORE_SECOND)).toEqual([]);
    const last = run.state().chat.last();
    expect(last).toMatchObject({ kind: "warning" });
    expect(last !== undefined && last.kind === "warning" && last.text).toContain(FORK_BUSY);
  });

  it("is refused while a rewind dialog is open and the slot is busy: the sentence goes in the DIALOG, not behind it", () => {
    const run = readyRun();
    run.send({ type: "open_rewind", turn: turnId(1) });
    run.send({ type: "compact" });
    expect(run.send(REWIND_BEFORE_SECOND)).toEqual([]);
    expect(run.state().forks.dialog?.error).toBe(FORK_BUSY);
    expect(run.state().chat.last()?.kind).not.toBe("warning");
  });

  it("is refused with no connection, in the same two places", () => {
    const run = readyRun();
    run.send({ type: "connection_status", status: { type: "offline" } });
    run.send({ type: "open_rewind", turn: turnId(1) });
    expect(run.send(REWIND_BEFORE_SECOND)).toEqual([]);
    expect(run.state().forks.dialog?.error).toBe(FORK_NOT_CONNECTED);
  });

  it("with no session on screen is a silent no-op", () => {
    const run = stepper(initialState());
    expect(run.send(FORK_BEFORE_SECOND)).toEqual([]);
    expect(run.state().pendingIntent).toBeNull();
  });

  it("sending clears the previous attempt's sentence from the dialog", () => {
    const run = readyRun();
    run.send({ type: "open_rewind", turn: turnId(1) });
    run.send(REWIND_BEFORE_SECOND);
    run.send({ type: "rpc_reply", outcome: failure({ kind: "turn_in_flight", session: "s9" as SessionId }) });
    expect(run.state().forks.dialog?.error).not.toBeNull();
    run.send(REWIND_BEFORE_SECOND);
    expect(run.state().forks.dialog?.error).toBeNull();
    expect(forkRunning(run.state())).toBe(true);
  });
});

describe("session_forked -- the switch, exactly as after session/create", () => {
  it("the fork joins the roster at once, then the source is unsubscribed, then the fork is installed and subscribed from the start", () => {
    const run = readyRun();
    run.send(FORK_BEFORE_SECOND);

    const afterAnswer = run.send({ type: "rpc_reply", outcome: forked() });
    expect(afterAnswer).toEqual([{ type: "send_request", body: { method: "stream/unsubscribe", params: { session: SOURCE } } }]);
    expect(run.state().pendingIntent).toMatchObject({ kind: "awaiting_unsubscribe_for_fork" });
    expect(run.state().sessions.map((row) => row.id).sort()).toEqual([SOURCE, FORK]);
    // Still on the source until the unsubscribe is answered: a refused fork must not have cost the
    // person their live transcript, and this is the proof the order is fork-then-unsubscribe.
    expect(activeSummary(run)?.id).toBe(SOURCE);

    const afterUnsubscribe = run.send({ type: "rpc_reply", outcome: ok({ type: "unsubscribed", session: SOURCE }) });
    expect(afterUnsubscribe).toEqual([
      { type: "send_request", body: { method: "stream/subscribe", params: { session: FORK, from_seq: 0 } } },
    ]);
    const state = run.state();
    expect(activeSummary(run)?.id).toBe(FORK);
    expect(activeSummary(run)?.forked_from).toEqual({ session: SOURCE, at: 7 });
    expect(state.pendingIntent).toEqual({ kind: "awaiting_subscribe", fromSeq: 0 });
    // The fresh session starts a fresh transcript: its copied events are about to replay into it.
    expect(state.chat.items()).toEqual([]);
    expect(state.seqHigh).toBeNull();

    run.send({ type: "rpc_reply", outcome: ok({ type: "subscribed", session: FORK, from_seq: 0 as never }) });
    expect(run.state().pendingIntent).toBeNull();
    expect(forkRunning(run.state())).toBe(false);
  });

  it("the source stays in the roster, still the same row, and the fork's row carries forked_from", () => {
    const run = readyRun();
    completeFork(run, FORK_BEFORE_SECOND, forked());
    const rows = run.state().sessions;
    expect(rows.find((row) => row.id === SOURCE)?.forked_from).toBeNull();
    expect(rows.find((row) => row.id === FORK)?.forked_from).toEqual({ session: SOURCE, at: 7 });
  });

  it("a rewind: the dialog closes with the answer and the restore becomes the fork's banner", () => {
    const run = readyRun();
    run.send({ type: "open_rewind", turn: turnId(1) });
    expect(run.state().forks.dialog).toEqual({ session: SOURCE, turn: 1, error: null });
    run.send(REWIND_BEFORE_SECOND);
    run.send({ type: "rpc_reply", outcome: forked(restoreSummary()) });
    expect(run.state().forks.dialog).toBeNull();
    expect(run.state().forks.restores.get(FORK)).toEqual({ fork: FORK, restore: restoreSummary(), undone: false, error: null });
  });

  it("a plain fork leaves no banner", () => {
    const run = readyRun();
    completeFork(run, FORK_BEFORE_SECOND, forked(null));
    expect(run.state().forks.restores.size).toBe(0);
  });

  it("cut before a message, the fork's composer is seeded with that message's text, for the fork's session", () => {
    const run = readyRun();
    completeFork(run, FORK_BEFORE_SECOND, forked());
    expect(run.state().forks.draftSeed).toEqual({ session: FORK, text: "second question" });
  });

  it("the seed is the message of the turn cut BEFORE, not the last one: forking before the first message seeds the first", () => {
    const run = readyRun();
    completeFork(run, { ...FORK_BEFORE_SECOND, before_turn: turnId(0) }, forked());
    expect(run.state().forks.draftSeed).toEqual({ session: FORK, text: "first question" });
  });

  it("a whole-conversation fork seeds nothing", () => {
    const run = readyRun();
    completeFork(run, { type: "fork_session", session: SOURCE, before_turn: null, restore_files: false }, forked());
    expect(run.state().forks.draftSeed).toBeNull();
  });

  it("applying the seed forgets it", () => {
    const run = readyRun();
    completeFork(run, FORK_BEFORE_SECOND, forked());
    run.send({ type: "draft_seed_applied" });
    expect(run.state().forks.draftSeed).toBeNull();
  });

  it("the banner survives switching away from the fork and back: it belongs to the fork, not to the screen", () => {
    const run = readyRun();
    run.send({ type: "open_rewind", turn: turnId(1) });
    completeFork(run, REWIND_BEFORE_SECOND, forked(restoreSummary()));
    run.send({ type: "switch_session", target: SOURCE });
    run.send({ type: "rpc_reply", outcome: ok({ type: "unsubscribed", session: FORK }) });
    run.send({ type: "rpc_reply", outcome: ok({ type: "session_resumed", summary: summary(), repaired: [] }) });
    run.send({ type: "rpc_reply", outcome: ok({ type: "subscribed", session: SOURCE, from_seq: 0 as never }) });
    expect(activeSummary(run)?.id).toBe(SOURCE);
    expect(run.state().forks.restores.get(FORK)?.restore.label).toBe("restore-1");
  });
});

describe("a fork the daemon refuses", () => {
  it("a refused rewind keeps the dialog open with the sentence, frees the slot, and puts nothing in the transcript", () => {
    const run = readyRun();
    run.send({ type: "open_rewind", turn: turnId(1) });
    run.send(REWIND_BEFORE_SECOND);
    const transcriptBefore = run.state().chat.length();
    const effects = run.send({ type: "rpc_reply", outcome: failure({ kind: "turn_in_flight", session: "s9" as SessionId }) });
    expect(effects).toEqual([]);
    expect(run.state().forks.dialog?.error).toBe("Another session is still working. Wait for it to finish, then try again.");
    expect(run.state().pendingIntent).toBeNull();
    expect(forkRunning(run.state())).toBe(false);
    expect(run.state().chat.length()).toBe(transcriptBefore);
    // Still on the source, still subscribed to it: nothing was unsubscribed.
    expect(activeSummary(run)?.id).toBe(SOURCE);
  });

  it("a rewind with no snapshot says the tooltip's words in the dialog", () => {
    const run = readyRun();
    run.send({ type: "open_rewind", turn: turnId(1) });
    run.send(REWIND_BEFORE_SECOND);
    run.send({
      type: "rpc_reply",
      outcome: failure({ kind: "no_snapshot", session: SOURCE, turn: turnId(1), reason: { reason: "no_such_turn" } }, "no snapshot", -32011),
    });
    expect(run.state().forks.dialog?.error).toBe(NO_SNAPSHOT_SENTENCE);
  });

  it("a refused plain fork is a warning in the transcript that says what was being done -- never the raw error row", () => {
    const run = readyRun();
    run.send(FORK_BEFORE_SECOND);
    run.send({ type: "rpc_reply", outcome: failure({ kind: "turn_in_flight", session: SOURCE }) });
    const last = run.state().chat.last();
    expect(last).toEqual({
      kind: "warning",
      text: "Could not fork this session. This session is still working. Wait for the turn to finish, then try again.",
      seq: undefined,
    });
    expect(run.state().pendingIntent).toBeNull();
  });

  it("a reply that is not a fork frees the slot and says so, instead of wedging it", () => {
    const run = readyRun();
    run.send({ type: "open_rewind", turn: turnId(1) });
    run.send(REWIND_BEFORE_SECOND);
    run.send({ type: "rpc_reply", outcome: ok({ type: "unsubscribed", session: SOURCE }) });
    expect(run.state().pendingIntent).toBeNull();
    expect(run.state().forks.dialog?.error).toBe(UNEXPECTED_FORK_REPLY);
  });

  it("the connection dropping mid-rewind leaves the dialog open and says so", () => {
    const run = readyRun();
    run.send({ type: "open_rewind", turn: turnId(1) });
    run.send(REWIND_BEFORE_SECOND);
    run.send({ type: "connection_status", status: { type: "offline" } });
    expect(run.state().pendingIntent).toBeNull();
    expect(run.state().forks.dialog?.error).toBe("The connection dropped before that finished. Try again once you are reconnected.");
  });
});

describe("the rewind dialog", () => {
  it("open_rewind opens it for the session and turn, sending nothing", () => {
    const run = readyRun();
    expect(run.send({ type: "open_rewind", turn: turnId(1) })).toEqual([]);
    expect(run.state().forks.dialog).toEqual({ session: SOURCE, turn: 1, error: null });
  });

  it("close_rewind closes it", () => {
    const run = readyRun();
    run.send({ type: "open_rewind", turn: turnId(1) });
    run.send({ type: "close_rewind" });
    expect(run.state().forks.dialog).toBeNull();
  });

  it("close_rewind is ignored while its request is out: it cannot be taken back, and the dialog has to say how it ended", () => {
    const run = readyRun();
    run.send({ type: "open_rewind", turn: turnId(1) });
    run.send(REWIND_BEFORE_SECOND);
    run.send({ type: "close_rewind" });
    expect(run.state().forks.dialog).not.toBeNull();
  });

  it("a session switch closes it: it asks about one message of the session just left", () => {
    const run = readyRun();
    run.send({ type: "open_rewind", turn: turnId(1) });
    run.send({ type: "switch_session", target: "s5" as SessionId });
    run.send({ type: "rpc_reply", outcome: ok({ type: "unsubscribed", session: SOURCE }) });
    run.send({ type: "rpc_reply", outcome: ok({ type: "session_resumed", summary: summary({ id: "s5" as SessionId }), repaired: [] }) });
    expect(run.state().forks.dialog).toBeNull();
  });

  it("open_rewind with no session on screen is a silent no-op", () => {
    const run = stepper(initialState());
    run.send({ type: "open_rewind", turn: turnId(1) });
    expect(run.state().forks.dialog).toBeNull();
  });
});

describe("undo_restore -- the banner's Undo and Redo", () => {
  /** A client on the fork, with the rewind's banner up. */
  function onTheFork(): ReturnType<typeof stepper> {
    const run = readyRun();
    run.send({ type: "open_rewind", turn: turnId(1) });
    completeFork(run, REWIND_BEFORE_SECOND, forked(restoreSummary({ label: "L1" })));
    return run;
  }

  it("sends workspace/undoRestore with the session and label of the restore, as the daemon gave them", () => {
    const run = onTheFork();
    const effects = run.send({ type: "undo_restore", session: SOURCE, label: "L1" });
    expect(effects).toEqual([{ type: "send_request", body: { method: "workspace/undoRestore", params: { session: SOURCE, label: "L1" } } }]);
    expect(run.state().pendingIntent).toEqual({ kind: "awaiting_undo_restore", fork: FORK });
    expect(restoreBusy(run.state())).toBe(true);
  });

  it("the answer becomes the banner's restore, undone; Redo sends the NEW label, and the next answer flips it back", () => {
    const run = onTheFork();
    run.send({ type: "undo_restore", session: SOURCE, label: "L1" });
    run.send({ type: "rpc_reply", outcome: restored({ label: "L2" }) });
    expect(run.state().pendingIntent).toBeNull();
    expect(restoreBusy(run.state())).toBe(false);
    expect(run.state().forks.restores.get(FORK)).toMatchObject({ undone: true, restore: { label: "L2" } });

    const redo = run.send({ type: "undo_restore", session: SOURCE, label: "L2" });
    expect(redo).toEqual([{ type: "send_request", body: { method: "workspace/undoRestore", params: { session: SOURCE, label: "L2" } } }]);
    run.send({ type: "rpc_reply", outcome: restored({ label: "L3" }) });
    expect(run.state().forks.restores.get(FORK)).toMatchObject({ undone: false, restore: { label: "L3" } });
  });

  it("a refusal is the banner's sentence: the banner keeps its restore, the slot is freed, and the transcript is untouched", () => {
    const run = onTheFork();
    const transcriptBefore = run.state().chat.length();
    run.send({ type: "undo_restore", session: SOURCE, label: "L1" });
    run.send({ type: "rpc_reply", outcome: failure({ kind: "turn_in_flight", session: "s9" as SessionId }) });
    expect(run.state().pendingIntent).toBeNull();
    expect(run.state().forks.restores.get(FORK)).toMatchObject({
      undone: false,
      restore: { label: "L1" },
      error: "Another session is still working. Wait for it to finish, then try again.",
    });
    expect(run.state().chat.length()).toBe(transcriptBefore);
  });

  it("is refused while the slot is busy, as the banner's sentence, nothing sent", () => {
    const run = onTheFork();
    run.send({ type: "compact" });
    expect(run.send({ type: "undo_restore", session: SOURCE, label: "L1" })).toEqual([]);
    expect(run.state().forks.restores.get(FORK)?.error).toBe(FORK_BUSY);
  });

  it("a pair no banner holds is a silent no-op", () => {
    const run = onTheFork();
    expect(run.send({ type: "undo_restore", session: SOURCE, label: "never-issued" })).toEqual([]);
    expect(run.state().pendingIntent).toBeNull();
  });

  it("restoreBusy is the refusal's own predicate: true while ANY request holds the slot (the fork's own subscribe included), or with no connection; false when idle", () => {
    const run = readyRun();
    run.send({ type: "open_rewind", turn: turnId(1) });
    run.send(REWIND_BEFORE_SECOND);
    run.send({ type: "rpc_reply", outcome: forked(restoreSummary({ label: "L1" })) });
    run.send({ type: "rpc_reply", outcome: ok({ type: "unsubscribed", session: SOURCE }) });
    // The fork is on screen and its banner is up, but its `stream/subscribe` still holds the slot: an
    // Undo clicked now would be refused, so the button is greyed rather than offered.
    expect(run.state().forks.restores.has(FORK)).toBe(true);
    expect(restoreBusy(run.state())).toBe(true);
    run.send({ type: "rpc_reply", outcome: ok({ type: "subscribed", session: FORK, from_seq: 0 as never }) });
    expect(restoreBusy(run.state())).toBe(false);
    run.send({ type: "connection_status", status: { type: "offline" } });
    expect(restoreBusy(run.state())).toBe(true);
  });

  it("dismiss_restore removes the banner, client-side only: nothing is sent", () => {
    const run = onTheFork();
    expect(run.send({ type: "dismiss_restore", fork: FORK })).toEqual([]);
    expect(run.state().forks.restores.size).toBe(0);
  });
});
