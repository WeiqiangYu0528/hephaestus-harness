import { describe, expect, it } from "vitest";

import { beginAnswer, initialQuestionQueue, questionsOfSession, refuseAnswer, requestQuestion, resolveQuestion } from "./questions";
import type { QuestionQueue } from "./questions";
import type { QuestionId } from "../wire/generated/QuestionId";
import type { QuestionPrompt } from "../wire/generated/QuestionPrompt";
import type { SessionId } from "../wire/generated/SessionId";

function questionId(n: number): QuestionId {
  return n as QuestionId;
}

function sessionId(id: string): SessionId {
  return id as SessionId;
}

function prompt(question = "Which database?"): QuestionPrompt {
  return {
    question,
    header: "Database",
    options: [
      { label: "SQLite", description: "one file" },
      { label: "Postgres", description: null },
    ],
    multiple: false,
  };
}

describe("requestQuestion", () => {
  it("queues a request at the tail, not yet sending and with no refusal", () => {
    const queue = requestQuestion(initialQuestionQueue(), questionId(4), sessionId("s1"), [prompt()]);
    expect(queue).toEqual([{ question: 4, session: "s1", questions: [prompt()], sending: false, error: null }]);
  });

  it("a second request queues behind the first, oldest first", () => {
    const first = requestQuestion(initialQuestionQueue(), questionId(4), sessionId("s1"), [prompt("one?")]);
    const second = requestQuestion(first, questionId(5), sessionId("s2"), [prompt("two?")]);
    expect(second.map((pending) => pending.question)).toEqual([4, 5]);
  });

  it("the same id twice is harmless: the server re-sends a pending request to a late subscriber", () => {
    const first = requestQuestion(initialQuestionQueue(), questionId(4), sessionId("s1"), [prompt()]);
    const again = requestQuestion(first, questionId(4), sessionId("s1"), [prompt()]);
    expect(again).toBe(first);
    expect(again).toHaveLength(1);
  });

  it("a re-sent request does not reset an answer that is already on the wire, or its refusal", () => {
    const queued = requestQuestion(initialQuestionQueue(), questionId(4), sessionId("s1"), [prompt()]);
    const sending = beginAnswer(queued, questionId(4));
    expect(sending).not.toBeNull();
    const again = requestQuestion(sending ?? [], questionId(4), sessionId("s1"), [prompt()]);
    expect(again[0]?.sending).toBe(true);
  });
});

describe("resolveQuestion", () => {
  const queue: QuestionQueue = [
    { question: questionId(4), session: sessionId("s1"), questions: [prompt()], sending: false, error: null },
    { question: questionId(5), session: sessionId("s1"), questions: [prompt()], sending: false, error: null },
  ];

  it("removes exactly the matching id and leaves the rest in order", () => {
    expect(resolveQuestion(queue, questionId(4)).map((pending) => pending.question)).toEqual([5]);
    expect(resolveQuestion(queue, questionId(5)).map((pending) => pending.question)).toEqual([4]);
  });

  it("an id this client never held is a silent no-op, not an error", () => {
    expect(resolveQuestion(queue, questionId(99))).toBe(queue);
  });

  it("resolving the same id twice is harmless", () => {
    const once = resolveQuestion(queue, questionId(4));
    expect(resolveQuestion(once, questionId(4))).toBe(once);
  });
});

describe("beginAnswer", () => {
  const queue = requestQuestion(
    requestQuestion(initialQuestionQueue(), questionId(4), sessionId("s1"), [prompt()]),
    questionId(5),
    sessionId("s1"),
    [prompt()],
  );

  it("marks only the named question as sending", () => {
    const next = beginAnswer(queue, questionId(5));
    expect(next?.map((pending) => pending.sending)).toEqual([false, true]);
  });

  it("clears the last refusal, so a retry starts from a clean card", () => {
    const refused = refuseAnswer(beginAnswer(queue, questionId(4)) ?? [], "question/respond: answer 1 is empty");
    expect(refused[0]?.error).toBe("question/respond: answer 1 is empty");
    expect(beginAnswer(refused, questionId(4))?.[0]).toMatchObject({ sending: true, error: null });
  });

  it("is null for an unknown id, so no `question/respond` is emitted for it", () => {
    expect(beginAnswer(queue, questionId(99))).toBeNull();
  });

  it("is null while an answer is already out, so a double click sends one answer", () => {
    const sending = beginAnswer(queue, questionId(4));
    expect(sending).not.toBeNull();
    expect(beginAnswer(sending ?? [], questionId(4))).toBeNull();
  });
});

describe("refuseAnswer", () => {
  it("keeps the question, shows the message, and takes input again", () => {
    const sending = beginAnswer(requestQuestion(initialQuestionQueue(), questionId(4), sessionId("s1"), [prompt()]), questionId(4));
    const refused = refuseAnswer(sending ?? [], "question/respond: answer 1 names no offered option");
    expect(refused).toHaveLength(1);
    expect(refused[0]).toMatchObject({ question: 4, sending: false, error: "question/respond: answer 1 names no offered option" });
  });

  it("goes to the oldest question with an answer outstanding, and to none when nothing is out", () => {
    const queue = requestQuestion(
      requestQuestion(initialQuestionQueue(), questionId(4), sessionId("s1"), [prompt()]),
      questionId(5),
      sessionId("s2"),
      [prompt()],
    );
    expect(refuseAnswer(queue, "boom")).toBe(queue);
    const second = beginAnswer(queue, questionId(5)) ?? [];
    expect(refuseAnswer(second, "boom").map((pending) => pending.error)).toEqual([null, "boom"]);
  });
});

describe("questionsOfSession", () => {
  it("keeps only the named session's questions, oldest first", () => {
    const queue = requestQuestion(
      requestQuestion(
        requestQuestion(initialQuestionQueue(), questionId(4), sessionId("s1"), [prompt("a?")]),
        questionId(5),
        sessionId("s2"),
        [prompt("b?")],
      ),
      questionId(6),
      sessionId("s1"),
      [prompt("c?")],
    );
    expect(questionsOfSession(queue, sessionId("s1")).map((pending) => pending.question)).toEqual([4, 6]);
    expect(questionsOfSession(queue, sessionId("s2")).map((pending) => pending.question)).toEqual([5]);
    expect(questionsOfSession(queue, sessionId("nobody"))).toEqual([]);
  });
});
