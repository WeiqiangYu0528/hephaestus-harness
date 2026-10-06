// The question card's selection logic, pure (the T3b brief; the ask_user spec, 2026-10-06): what
// the person has picked and typed so far, when Send may be pressed, and the `question/respond`
// answers that come out of it. `ui/QuestionTakeover.tsx` renders it and holds one `QuestionDrafts`
// in `useState`; every rule worth testing lives here instead, where vitest can reach it with no
// DOM (Global Constraint 13).
//
// THE RULES, in one place:
//   - A single-choice question is a radio group: picking an option replaces the one picked before.
//     A multiple-choice question is a checkbox group: picking toggles.
//   - "Other" is the last row of every question, a text field for a free answer. It counts as
//     selected exactly when it holds something besides whitespace, so typing in it selects it and
//     clearing it deselects it. In a single choice that makes it a rival of the options (typing
//     replaces the picked option, picking an option empties the field), so what is on screen is
//     what is sent; in a multiple choice it adds to the options.
//   - A question is answered when it has at least one option picked or some text typed: the
//     server's own rule for an answer (`validate_answers`: a label or non-blank text, one answer
//     per question, more than one label only for `multiple`). Send waits for every question.
//   - An answer's labels come out in OPTION order and its text trimmed, `null` when there is none.
import type { QuestionAnswer } from "../wire/generated/QuestionAnswer";
import type { QuestionPrompt } from "../wire/generated/QuestionPrompt";

/** What the person has done to one question. */
export interface QuestionDraft {
  /** Indices into the question's `options` that are picked, ascending. */
  readonly picked: readonly number[];
  /** The raw text of the "Other" field, untrimmed, exactly as typed. */
  readonly other: string;
}

/** One draft per question, in the order the questions were asked. */
export type QuestionDrafts = readonly QuestionDraft[];

const EMPTY_DRAFT: QuestionDraft = { picked: [], other: "" };

export function initialDrafts(questions: readonly QuestionPrompt[]): QuestionDrafts {
  return questions.map(() => EMPTY_DRAFT);
}

/** Whether the "Other" field counts as an answer: it holds something besides whitespace. */
export function isOtherSelected(draft: QuestionDraft): boolean {
  return draft.other.trim() !== "";
}

/** Whether the question has an answer: an option picked, or some text typed. */
export function isAnswered(draft: QuestionDraft): boolean {
  return draft.picked.length > 0 || isOtherSelected(draft);
}

/** Whether Send is enabled: there is something to answer and every question has an answer. */
export function canSend(drafts: QuestionDrafts): boolean {
  return drafts.length > 0 && drafts.every(isAnswered);
}

/** The index of the first question with no answer, or `null` when every one has one. */
export function firstUnanswered(drafts: QuestionDrafts): number | null {
  const index = drafts.findIndex((draft) => !isAnswered(draft));
  return index === -1 ? null : index;
}

/** `drafts` with question `index`'s draft replaced. Callers have already checked that it exists. */
function withDraft(drafts: QuestionDrafts, index: number, draft: QuestionDraft): QuestionDrafts {
  return drafts.map((current, at) => (at === index ? draft : current));
}

/** The person picks option `option` of question `question`. Single choice: it replaces whatever
 * was picked and empties the "Other" field. Multiple choice: it toggles, and the field keeps its
 * text. A question or option that does not exist changes nothing. */
export function chooseOption(questions: readonly QuestionPrompt[], drafts: QuestionDrafts, question: number, option: number): QuestionDrafts {
  const prompt = questions[question];
  const draft = drafts[question];
  if (prompt === undefined || draft === undefined || !Number.isInteger(option) || option < 0 || option >= prompt.options.length) {
    return drafts;
  }
  if (!prompt.multiple) {
    return withDraft(drafts, question, { picked: [option], other: "" });
  }
  const picked = draft.picked.includes(option) ? draft.picked.filter((at) => at !== option) : [...draft.picked, option].sort((a, b) => a - b);
  return withDraft(drafts, question, { ...draft, picked });
}

/** The person types in question `question`'s "Other" field, which now reads `text`. Single
 * choice: text that is more than whitespace replaces the picked option (blank text leaves it).
 * Multiple choice: the picked options stay. */
export function typeOther(questions: readonly QuestionPrompt[], drafts: QuestionDrafts, question: number, text: string): QuestionDrafts {
  const prompt = questions[question];
  const draft = drafts[question];
  if (prompt === undefined || draft === undefined) {
    return drafts;
  }
  const picked = !prompt.multiple && text.trim() !== "" ? [] : draft.picked;
  return withDraft(drafts, question, { picked, other: text });
}

/** A digit key, `1` to `9`: picks that option of the FIRST UNANSWERED question, so a person can
 * answer a card by number from the first question to the last. Nothing happens when every
 * question already has an answer, or when the question has no option that number. */
export function chooseByDigit(questions: readonly QuestionPrompt[], drafts: QuestionDrafts, digit: number): QuestionDrafts {
  const question = firstUnanswered(drafts);
  return question === null ? drafts : chooseOption(questions, drafts, question, digit - 1);
}

/** The `question/respond` answers for `drafts`: one per question, in order, each the picked
 * labels in option order and the trimmed text (`null` when the field holds only whitespace). Only
 * meaningful when {@link canSend} is true -- the server refuses an answer with neither. */
export function answersOf(questions: readonly QuestionPrompt[], drafts: QuestionDrafts): QuestionAnswer[] {
  return questions.map((prompt, index) => {
    const draft = drafts[index] ?? EMPTY_DRAFT;
    const selected = [...draft.picked]
      .sort((a, b) => a - b)
      .map((at) => prompt.options[at]?.label)
      .filter((label): label is string => label !== undefined);
    return { selected, text: isOtherSelected(draft) ? draft.other.trim() : null };
  });
}
