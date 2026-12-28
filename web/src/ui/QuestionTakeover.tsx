// The `ask_user` question card (the T3b brief; the ask_user spec, 2026-10-06). The model has
// stopped mid-turn to put one to four multiple-choice questions to the person, and the card sits in
// the composer's own slot until they answer or skip: like the approval takeover (`ui/App.tsx` is
// the one place that decides which of the two, or the composer, is on screen), it REPLACES the
// composer rather than sitting beside it, in the composer's own outer wrapper and card classes, so
// answering swaps one card for another and nothing around it moves.
//
// ONE CARD FOR ONE REQUEST: every question of the request is on the card, each with its optional
// header as a small chip, its text, its options as a radio group (checkboxes when the model said
// `multiple`) and a last "Other" row with a text field for a free answer. Send answers them all
// (`question/respond` carries one answer per question) and is disabled until each has an option
// picked or some text typed; Skip sends `answers: null`. `ui/questionModel.ts` owns every rule
// about what is selected and what goes on the wire; this file draws it and holds one
// `QuestionDrafts` in `useState`.
//
// THE KEYBOARD is the browser's own wherever it can be: radios and checkboxes choose with the
// arrows and Space, and the card is a `<form>`, so Enter in the text field -- or on Send --
// submits when Send is enabled and does nothing when it is not (an implicit submission is blocked
// by a disabled default button). One listener of this card's own: with focus NOT in a text field
// (`isEditableTarget`, the guard the approval takeover already has), the digits 1 to 9 choose that
// option of the first unanswered question. Unlike the approval's single keys there is no arming
// delay and no capture phase: a stray digit only ticks a box, and nothing is sent until Send. And
// Escape does NOTHING here -- no handler, no `keydown` branch -- because a stray Escape must not
// throw away the model's question; Skip is the one deliberate way out.
//
// EVERYTHING THE MODEL WROTE crosses `sanitize(_, "strict")` before it reaches the DOM (the
// header, the question, each label and description), like every other model-authored string in
// this client. That is display only: an answer names the option's RAW label, which is what the
// server matches against.
import type { ReactElement } from "react";
import { useEffect, useId, useRef, useState } from "react";

import type { PendingQuestion } from "../runtime/store";
import { sanitize } from "../runtime/store";
import type { QuestionAnswer } from "../wire/generated/QuestionAnswer";
import { isEditableTarget } from "./ApprovalTakeover";
import { ICON_STROKE, IconQuestion } from "./icons";
import { answersOf, canSend, chooseByDigit, chooseOption, firstUnanswered, initialDrafts, isOtherSelected, typeOther } from "./questionModel";

/** Model-authored text, for display: the strict profile, text only. */
function safe(text: string): string {
  return sanitize(text, "strict").text;
}

/** What {@link digitForKeyEvent} reads off one `keydown`. Structural, so a test drives it with a
 * plain object (Global Constraint 13, no DOM); a real `KeyboardEvent` satisfies it. */
export type QuestionKeyEvent = Pick<KeyboardEvent, "key" | "ctrlKey" | "metaKey" | "altKey" | "repeat" | "isComposing" | "defaultPrevented" | "target">;

/** The digit (1 to 9) a keydown stands for, or `null` for "not a choice": a key aimed at a text
 * field ({@link isEditableTarget} -- typing "2" into Other is typing), a modifier chord (Cmd+1
 * and Ctrl+1 belong to the browser and the OS), a held key, a key mid-composition, one something
 * earlier already handled, or any key that is not a digit -- Escape included. Shift is allowed: on
 * some layouts the digit row needs it. */
export function digitForKeyEvent(event: QuestionKeyEvent): number | null {
  if (event.repeat || event.isComposing || event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey || isEditableTarget(event.target)) {
    return null;
  }
  return /^[1-9]$/.test(event.key) ? Number(event.key) : null;
}

/** The two buttons' shared geometry -- `ApprovalTakeover`'s 28px round pill, 12px medium type. */
const BUTTON_CLASS =
  "inline-flex h-[28px] items-center rounded-full px-3 text-[12px] font-medium transition-colors duration-(--dur-fast) ease-(--ease)";

export interface QuestionTakeoverProps {
  readonly pending: PendingQuestion;
  /** How many MORE questions wait behind this one for the same session -- computed by the caller
   * (`ui/App.tsx`), so this component never has to know about the whole queue. */
  readonly queuedCount: number;
  /** Send: one answer per question, in order (`question/respond`). */
  readonly onAnswer: (answers: QuestionAnswer[]) => void;
  /** Skip: the same request with `answers: null`. */
  readonly onDismiss: () => void;
}

export function QuestionTakeover({ pending, queuedCount, onAnswer, onDismiss }: QuestionTakeoverProps): ReactElement {
  const { questions } = pending;
  const [drafts, setDrafts] = useState(() => initialDrafts(questions));
  const baseId = useId();
  // Whether an answer is on the wire, read by the digit listener below through a ref: it is
  // registered once per mount, and re-registering on every store tick is what a closed-over
  // `pending.sending` would cost (the same reason `ApprovalTakeover` reads `onDecide` through one).
  const lockedRef = useRef(pending.sending);
  useEffect(() => {
    lockedRef.current = pending.sending;
  }, [pending.sending]);

  useEffect(() => {
    function handleKeyDown(event: KeyboardEvent): void {
      if (event.target instanceof Element && event.target.closest("dialog[data-diff-review]")) return;
      const digit = digitForKeyEvent(event);
      if (digit !== null && !lockedRef.current) {
        setDrafts((current) => chooseByDigit(questions, current, digit));
      }
    }
    document.addEventListener("keydown", handleKeyDown);
    return () => document.removeEventListener("keydown", handleKeyDown);
  }, [questions]);

  const locked = pending.sending;
  const sendable = canSend(drafts) && !locked;
  const hinted = firstUnanswered(drafts);

  return (
    // The composer's own outer wrapper, so the card occupies exactly the slot the composer did.
    <div className="mx-auto w-full max-w-[800px] shrink-0 px-[26px] pt-[6px] pb-[15px]">
      {/* `role="dialog"` and no `aria-modal`: the card replaces the composer, but the transcript
          above it stays readable and usable -- a question often depends on it. */}
      <section
        role="dialog"
        aria-label="question for you"
        aria-busy={locked}
        data-testid="question-card"
        data-question-open="true"
        className="rounded-composer border border-rule-strong bg-surface-card p-[14px] shadow-composer"
      >
        <form
          onSubmit={(event) => {
            event.preventDefault();
            if (sendable) {
              onAnswer(answersOf(questions, drafts));
            }
          }}
        >
          <div className="flex items-center gap-2">
            <IconQuestion size={15} strokeWidth={ICON_STROKE} aria-hidden="true" className="shrink-0 text-accent" />
            <h2 className="text-[13px] leading-[18px] font-semibold text-strong">
              Question for you{queuedCount > 0 ? ` (+${queuedCount} queued)` : ""}
            </h2>
          </div>
          {/* The questions scroll inside the card, the buttons do not: four questions of four
              options are taller than a short window, and Send must stay in reach. */}
          <div className="slim-scroll max-h-[60dvh] overflow-y-auto">
            {questions.map((prompt, q) => {
              const draft = drafts[q];
              if (draft === undefined) {
                return null;
              }
              const questionId = `${baseId}-q${q}`;
              const header = prompt.header === null ? "" : safe(prompt.header);
              return (
                <div key={q} data-question-index={q} className="mt-3 first:mt-2.5">
                  <div className="flex items-start gap-2">
                    {header === "" ? null : (
                      <span
                        data-question-role="header"
                        className="mt-px inline-flex shrink-0 items-center rounded-full bg-surface-field px-2 py-px text-[11px] leading-[16px] font-medium text-muted"
                      >
                        {header}
                      </span>
                    )}
                    <p
                      id={`${questionId}-text`}
                      data-question-role="text"
                      className="min-w-0 text-[13px] leading-[18px] whitespace-pre-wrap text-strong [overflow-wrap:anywhere]"
                    >
                      {safe(prompt.question)}
                    </p>
                  </div>
                  <div role={prompt.multiple ? "group" : "radiogroup"} aria-labelledby={`${questionId}-text`} className="mt-1.5 flex flex-col gap-px">
                    {prompt.options.map((option, o) => {
                      const picked = draft.picked.includes(o);
                      const description = option.description === null ? "" : safe(option.description);
                      return (
                        <label
                          key={o}
                          className={
                            "flex cursor-pointer items-start gap-2 rounded-chip px-2 py-1.5 transition-colors duration-(--dur-fast) ease-(--ease) " +
                            (picked ? "bg-surface-field" : "hover:bg-surface-selected")
                          }
                        >
                          <input
                            type={prompt.multiple ? "checkbox" : "radio"}
                            name={questionId}
                            checked={picked}
                            disabled={locked}
                            aria-labelledby={`${questionId}-o${o}`}
                            aria-describedby={description === "" ? undefined : `${questionId}-o${o}-description`}
                            onChange={() => setDrafts((current) => chooseOption(questions, current, q, o))}
                            className="mt-[2px] size-[14px] shrink-0 cursor-pointer accent-accent"
                          />
                          <span className="min-w-0 flex-1">
                            <span id={`${questionId}-o${o}`} className="block text-[13px] leading-[18px] text-body [overflow-wrap:anywhere]">
                              {safe(option.label)}
                            </span>
                            {description === "" ? null : (
                              <span id={`${questionId}-o${o}-description`} className="block text-[12px] leading-[17px] text-muted [overflow-wrap:anywhere]">
                                {description}
                              </span>
                            )}
                          </span>
                          {/* The digit that picks this option, shown only for the question the
                              digits are aimed at (the first unanswered). Invisible, not removed,
                              so nothing shifts when the aim moves to the next question. */}
                          {o < 9 ? (
                            <kbd
                              aria-hidden="true"
                              className={"shrink-0 font-mono text-[11px] leading-[18px] font-normal text-faint" + (hinted === q && !locked ? "" : " invisible")}
                            >
                              {o + 1}
                            </kbd>
                          ) : null}
                        </label>
                      );
                    })}
                    {/* Other: the last row of every question. Typing selects it, clearing deselects
                        it (`questionModel.ts`); it has no control of its own because it needs
                        none -- the field IS the choice, and `border-accent` says it is the one
                        selected. */}
                    <div className="flex items-center gap-2 px-2 py-1">
                      <span aria-hidden="true" className="size-[14px] shrink-0" />
                      <span className="shrink-0 text-[13px] leading-[18px] text-muted">Other</span>
                      <input
                        type="text"
                        value={draft.other}
                        disabled={locked}
                        aria-label={`other answer for question ${q + 1}`}
                        placeholder="Type your own answer"
                        autoComplete="off"
                        onChange={(event) => setDrafts((current) => typeOther(questions, current, q, event.target.value))}
                        className={
                          "h-[26px] min-w-0 flex-1 rounded-chip border bg-surface-page px-2 text-[13px] text-body placeholder:text-faint " +
                          (isOtherSelected(draft) ? "border-accent" : "border-rule-strong")
                        }
                      />
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
          {/* The server's own words for why it refused the last answer. The card stays, so the
              person can fix it and send again. A tinted note in BODY ink, not danger ink: danger
              on its own tint is under 3:1 in the light theme (ui-mac-native-plan.md D11). */}
          {pending.error === null ? null : (
            <p role="alert" data-question-role="error" className="mt-2 rounded-[8px] bg-tint-bad px-2.5 py-1.5 text-[12px] text-body [overflow-wrap:anywhere]">
              {safe(pending.error)}
            </p>
          )}
          <div className="mt-3 flex items-center justify-end gap-2">
            <button
              type="button"
              disabled={locked}
              onClick={onDismiss}
              className={BUTTON_CLASS + " border border-rule-strong text-body enabled:hover:bg-surface-selected disabled:text-faint"}
            >
              Skip
            </button>
            <button
              type="submit"
              disabled={!sendable}
              className={BUTTON_CLASS + " bg-accent text-on-accent enabled:hover:bg-accent-hover disabled:bg-surface-field disabled:text-faint"}
            >
              Send
            </button>
          </div>
        </form>
      </section>
    </div>
  );
}
