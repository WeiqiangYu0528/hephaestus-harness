// The `ask_user` question queue's pure state machine (the T3b brief; the ask_user spec,
// 2026-10-06). The sibling of `runtime/approvals.ts`, and deliberately smaller: a question carries
// no capability gate of its own (`question/respond` rides the `Approvals` arm, and a server that
// does not serve it refuses the request `NotYetServed`, which the card shows), and nothing here
// decides which key means what -- `ui/questionModel.ts` owns the selection logic, this file only
// keeps the questions the server has asked and not yet resolved. Pure: `runtime/reducer.ts` is
// the only caller (Global Constraint 20).
import type { QuestionId } from "../wire/generated/QuestionId";
import type { QuestionPrompt } from "../wire/generated/QuestionPrompt";
import type { SessionId } from "../wire/generated/SessionId";

/** One question set the server is waiting on, as this client holds it. `sending` and `error` are
 * the whole of what this client adds to the wire's own `question/request`: an answer is on the
 * wire and its reply has not landed (the card holds still, so a second click cannot send a second
 * answer), and the server's refusal of the last answer (the card stays up and says why). */
export interface PendingQuestion {
  readonly question: QuestionId;
  /** The session whose turn is parked on it -- what `questionsForActiveSession` filters by. */
  readonly session: SessionId;
  /** The questions, 1 to 4, in the order the answers must come back in. */
  readonly questions: readonly QuestionPrompt[];
  readonly sending: boolean;
  readonly error: string | null;
}

/** Oldest first, exactly like `ApprovalQueue`: index `0` is the one a card shows once nothing
 * older is waiting for the same session. A plain array (Global Constraint 9). */
export type QuestionQueue = readonly PendingQuestion[];

export function initialQuestionQueue(): QuestionQueue {
  return [];
}

/** A `question/request` arrived: queued at the tail. The server re-sends a pending request to a
 * client that reconnects or subscribes late, so an id already queued is left exactly as it is --
 * its `sending` and `error` included -- rather than queued twice or reset. */
export function requestQuestion(
  queue: QuestionQueue,
  question: QuestionId,
  session: SessionId,
  questions: readonly QuestionPrompt[],
): QuestionQueue {
  if (queue.some((pending) => pending.question === question)) {
    return queue;
  }
  return [...queue, { question, session, questions, sending: false, error: null }];
}

/** A `question/resolved` arrived (answered here or elsewhere, dismissed, timed out, cancelled by
 * an interrupt, or the turn ended): the matching id leaves the queue. A SILENT no-op for an id
 * this client never held -- `question/resolved` is sent to everyone who was told, and a client
 * that connected after the question was asked was never told. */
export function resolveQuestion(queue: QuestionQueue, question: QuestionId): QuestionQueue {
  return queue.some((pending) => pending.question === question) ? queue.filter((pending) => pending.question !== question) : queue;
}

/** The answer (or the dismissal) for `question` is about to go on the wire: marks it `sending` and
 * clears the last refusal. `null` when there is nothing to send -- an unknown id, or one whose
 * answer is already out -- so the caller emits no second `question/respond`. */
export function beginAnswer(queue: QuestionQueue, question: QuestionId): QuestionQueue | null {
  const target = queue.find((pending) => pending.question === question);
  if (target === undefined || target.sending) {
    return null;
  }
  return queue.map((pending) => (pending === target ? { ...pending, sending: true, error: null } : pending));
}

/** The server refused an answer: the card stays, shows `message`, and takes input again. A
 * control reply names no question (the -32602 for bad answers carries no id), so the refusal goes
 * to the oldest question with an answer outstanding -- the only one in practice, since the card
 * holds still while it is `sending` and the composer slot shows one card at a time. */
export function refuseAnswer(queue: QuestionQueue, message: string): QuestionQueue {
  const target = queue.find((pending) => pending.sending);
  if (target === undefined) {
    return queue;
  }
  return queue.map((pending) => (pending === target ? { ...pending, sending: false, error: message } : pending));
}

/** The questions waiting on `session`, oldest first. */
export function questionsOfSession(queue: QuestionQueue, session: SessionId): readonly PendingQuestion[] {
  return queue.filter((pending) => pending.session === session);
}
