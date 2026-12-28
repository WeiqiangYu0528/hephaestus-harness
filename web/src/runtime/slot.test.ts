import { describe, expect, it } from "vitest";

import type { ApprovalId } from "../wire/generated/ApprovalId";
import type { QuestionId } from "../wire/generated/QuestionId";
import type { Response } from "../wire/generated/Response";
import type { RpcError } from "../wire/generated/RpcError";
import type { SessionId } from "../wire/generated/SessionId";
import type { TurnId } from "../wire/generated/TurnId";
import { REQUEST_METHODS } from "../wire/generated/kinds";
import { CONTROL } from "./methods";
import { isControlMethod, RequestInFlightError, type RoutableFrame, Slot, type WireWriter } from "./slot";

// Test-only smart constructors -- see `wire/codec.ts`'s own file header for why production code
// never does this blindly; a hand-picked literal in a test fixture is a different claim than
// decoding an untrusted wire value.
function sessionId(value: string): SessionId {
  return value as SessionId;
}
function turnId(value: number): TurnId {
  return value as TurnId;
}
function approvalId(value: number): ApprovalId {
  return value as ApprovalId;
}

function fakeWriter(): { writer: WireWriter; lines: string[] } {
  const lines: string[] = [];
  return { writer: { write: (line) => lines.push(line) }, lines };
}

function replyFrame(id: bigint, result: Response): RoutableFrame {
  return { type: "reply", value: { jsonrpc: "2.0", id, result } };
}

function errorReplyFrame(id: bigint, error: RpcError): RoutableFrame {
  return { type: "reply", value: { jsonrpc: "2.0", id, error } };
}

const listSessions = { method: "session/list", params: { limit: 20, cwd: null, hidden: "exclude" } } as const;

describe("isControlMethod", () => {
  it("is exactly runtime/methods.ts's CONTROL over every request method: the two lists say the same thing, question/respond included", () => {
    const control: readonly string[] = CONTROL;
    for (const method of REQUEST_METHODS) {
      expect(isControlMethod(method), method).toBe(control.includes(method));
    }
    expect(isControlMethod("question/respond")).toBe(true);
    // Notifications are not requests: none of them is a control method.
    for (const notification of ["approval/request", "question/request", "question/resolved"]) {
      expect(isControlMethod(notification), notification).toBe(false);
    }
  });
});

describe("Slot", () => {
  it("ids mint sequentially, and a refused send burns no id", () => {
    const { writer, lines } = fakeWriter();
    const slot = new Slot(writer);

    const id1 = slot.send(listSessions);
    expect(id1).toBe(1n);
    expect(lines).toHaveLength(1);

    expect(() => slot.send(listSessions)).toThrow(RequestInFlightError);
    expect(lines).toHaveLength(1); // the refused send wrote nothing

    // Free the slot, then send again -- the next id must be 2, not 3: the refused attempt
    // above must not have burned an id (Global Constraint 7's third consequence).
    slot.route(replyFrame(1n, { type: "sessions", sessions: [] }));
    const id2 = slot.send(listSessions);
    expect(id2).toBe(2n);
  });

  it("a write that throws burns no id -- the next send reuses the same number", () => {
    let shouldFail = true;
    const lines: string[] = [];
    const writer: WireWriter = {
      write: (line) => {
        if (shouldFail) {
          shouldFail = false;
          throw new Error("simulated write failure");
        }
        lines.push(line);
      },
    };
    const slot = new Slot(writer);

    expect(() => slot.send(listSessions)).toThrow();
    expect(slot.inFlight()).toBeNull(); // the failed send never filled the slot

    const id = slot.send(listSessions);
    expect(id).toBe(1n); // NOT 2n -- the failed write never burned an id
    expect(lines).toHaveLength(1);
  });

  it("the deadlock test: a control send reaches the wire while the slot is occupied; an ordinary send does not", () => {
    const { writer, lines } = fakeWriter();
    const slot = new Slot(writer);

    slot.send({ method: "turn/submit", params: { session: sessionId("s1"), content: [] } });
    expect(lines).toHaveLength(1);

    const controlId = slot.sendControl({
      method: "approval/respond",
      params: { approval: approvalId(0), decision: "allow_once" },
    });
    expect(controlId).toBe(2n);
    expect(lines).toHaveLength(2); // the control frame reached the wire
    expect(slot.inFlight()?.method).toBe("turn/submit"); // the main slot is untouched
    expect(slot.controlInFlight()).toBe(1);

    // A test that only checked "the app does not crash" would pass against a deadlocking
    // implementation (spec §4.3) -- the load-bearing assertion is that this THROWS, and that
    // it never reaches the wire.
    expect(() => slot.send(listSessions)).toThrow(RequestInFlightError);
    expect(lines).toHaveLength(2);
  });

  it("question/respond is a control send: it reaches the wire while a turn holds the slot, and its reply is routed back with its own method name", () => {
    const { writer, lines } = fakeWriter();
    const slot = new Slot(writer);
    slot.send({ method: "turn/submit", params: { session: sessionId("s1"), content: [] } });

    const id = slot.sendControl({ method: "question/respond", params: { question: 4 as QuestionId, answers: null } });
    expect(id).toBe(2n);
    expect(lines).toHaveLength(2);
    expect(JSON.parse(lines[1] ?? "{}")).toMatchObject({ method: "question/respond", params: { question: 4, answers: null } });
    expect(slot.controlInFlight()).toBe(1);

    const routed = slot.route(replyFrame(2n, { type: "question_recorded", question: 4 as QuestionId }));
    expect(routed.type).toBe("reply");
    if (routed.type !== "reply") {
      throw new Error("expected a reply");
    }
    expect(routed.pending.method).toBe("question/respond");
    expect(isControlMethod(routed.pending.method)).toBe(true);
    expect(slot.inFlight()?.method).toBe("turn/submit"); // the main slot survived the detour untouched
  });

  it("route resolves a control answer while the main slot is occupied, leaving the slot exactly as it was", () => {
    const { writer } = fakeWriter();
    const slot = new Slot(writer);
    slot.send({ method: "turn/submit", params: { session: sessionId("s1"), content: [] } });
    slot.sendControl({ method: "turn/interrupt", params: { session: sessionId("s1") } });

    const routed = slot.route(replyFrame(2n, { type: "interrupted", session: sessionId("s1") }));

    expect(routed.type).toBe("reply");
    if (routed.type !== "reply") {
      throw new Error("expected a reply");
    }
    expect(routed.pending.method).toBe("turn/interrupt");
    expect(routed.pending.interruptSession).toBe(sessionId("s1"));
    expect(slot.controlInFlight()).toBe(0);
    // The load-bearing assertion (this task's own test (7), and the other half of the deadlock
    // test): NO slot-freed bookkeeping ran off a control reply -- the main slot survived its
    // control detour untouched. (The actual "queued submit drains" bookkeeping this mirrors in
    // `crates/tui/src/app.rs:on_reply` lives in the reducer a later task builds; at this layer,
    // "the main slot is untouched" is the whole claim there is to pin.)
    expect(slot.inFlight()?.method).toBe("turn/submit");

    // Then the turn's own answer, on the main slot, as always.
    const turnReply = slot.route(
      replyFrame(1n, { type: "turn_submitted", session: sessionId("s1"), turn: turnId(0) }),
    );
    expect(turnReply.type).toBe("reply");
    if (turnReply.type !== "reply") {
      throw new Error("expected a reply");
    }
    expect(turnReply.pending.method).toBe("turn/submit");
    expect(slot.inFlight()).toBeNull();
  });

  it("an unknown id is still a stray, with both the slot and the control list left untouched", () => {
    const { writer } = fakeWriter();
    const slot = new Slot(writer);
    slot.send(listSessions);
    slot.sendControl({ method: "turn/interrupt", params: { session: sessionId("s1") } });

    const routed = slot.route(replyFrame(99n, { type: "interrupted", session: sessionId("s1") }));

    expect(routed.type).toBe("stray");
    if (routed.type !== "stray") {
      throw new Error("expected a stray");
    }
    expect(routed.response.id).toBe(99n);
    expect(slot.inFlight()).not.toBeNull();
    expect(slot.controlInFlight()).toBe(1);
  });

  it("notifications pass through untouched and leave the slot as-is", () => {
    const { writer } = fakeWriter();
    const slot = new Slot(writer);
    slot.send(listSessions);

    const routed = slot.route({
      type: "notification",
      value: {
        jsonrpc: "2.0",
        method: "approval/resolved",
        params: { approval: approvalId(0), session: sessionId("s1") },
      },
    });

    expect(routed.type).toBe("notification");
    expect(slot.inFlight()).not.toBeNull();
  });

  it("an error reply is routed as a Reply carrying the RpcError, not a Stray", () => {
    const { writer } = fakeWriter();
    const slot = new Slot(writer);
    slot.send(listSessions);
    const error: RpcError = { code: -32000, message: "boom", data: null };

    const routed = slot.route(errorReplyFrame(1n, error));

    expect(routed.type).toBe("reply");
    if (routed.type !== "reply") {
      throw new Error("expected a reply");
    }
    expect(routed.outcome.ok).toBe(false);
    expect(routed.pending.method).toBe("session/list");
    expect(slot.inFlight()).toBeNull();
  });
});
