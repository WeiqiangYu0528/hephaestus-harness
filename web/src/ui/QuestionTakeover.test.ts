// `QuestionTakeover.tsx` is a `.tsx` render with no DOM to render into at layer 1 (Global
// Constraint 13, no jsdom), so this file does what `ApprovalTakeover.test.ts` does: `react-dom/
// server`'s `renderToStaticMarkup` pins what the e2e suite reads off the card -- the dialog and its
// hooks, the controls and their accessible names, the buttons' enabled state -- and the one pure
// function the card's own keyboard listener is made of, `digitForKeyEvent`, is driven with plain
// objects. What the selections DO (replace, toggle, Other, the answers that come out) is
// `questionModel.test.ts`'s; the same claims against a real browser are
// `tests/e2e/ask-user.spec.ts`. A static render runs no effects and holds the initial state, so
// everything below is the card as it first appears, or with an error or an answer in flight.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import type { PendingQuestion } from "../runtime/store";
import type { QuestionId } from "../wire/generated/QuestionId";
import type { QuestionPrompt } from "../wire/generated/QuestionPrompt";
import type { SessionId } from "../wire/generated/SessionId";
import { digitForKeyEvent, QuestionTakeover } from "./QuestionTakeover";
import type { QuestionKeyEvent } from "./QuestionTakeover";

function asked(questions: readonly QuestionPrompt[], overrides: Partial<PendingQuestion> = {}): PendingQuestion {
  return { question: 3 as QuestionId, session: "s1" as SessionId, questions, sending: false, error: null, ...overrides };
}

const DATABASE: QuestionPrompt = {
  question: "Which database should the project use?",
  header: "Database",
  options: [
    { label: "SQLite", description: "One file, no server to run." },
    { label: "Postgres", description: "A server, built for several writers." },
    { label: "DuckDB", description: null },
  ],
  multiple: false,
};

const CHECKS: QuestionPrompt = {
  question: "Which checks should run?",
  header: null,
  options: [
    { label: "Tests", description: null },
    { label: "Docs", description: null },
  ],
  multiple: true,
};

function render(pending: PendingQuestion, queuedCount = 0): string {
  return renderToStaticMarkup(createElement(QuestionTakeover, { pending, queuedCount, onAnswer: () => undefined, onDismiss: () => undefined }));
}

/** The opening tag of the first `<button>` whose text is `text`. */
function buttonTag(html: string, text: string): string {
  const match = new RegExp(`<button[^>]*>${text}</button>`).exec(html);
  if (match === null) {
    throw new Error(`no <${text}> button in ${html}`);
  }
  return match[0];
}

function count(html: string, needle: string | RegExp): number {
  return html.match(typeof needle === "string" ? new RegExp(needle.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"), "g") : needle)?.length ?? 0;
}

describe("the card's frame", () => {
  const html = render(asked([DATABASE]));

  it("is a dialog named 'question for you' with the test id the e2e suite reads, and is not modal", () => {
    expect(html).toContain('role="dialog"');
    expect(html).toContain('aria-label="question for you"');
    expect(html).toContain('data-testid="question-card"');
    expect(html).not.toContain("aria-modal");
  });

  it("sits in the composer's own slot wrapper and card classes", () => {
    expect(html).toContain("mx-auto w-full max-w-[800px] shrink-0 px-[26px] pt-[6px] pb-[15px]");
    expect(html).toContain("rounded-composer border border-rule-strong bg-surface-card");
    expect(html).toContain("shadow-composer");
  });

  it("titles itself, and counts the questions queued behind it", () => {
    expect(html).toContain("Question for you<");
    expect(render(asked([DATABASE]), 2)).toContain("Question for you (+2 queued)");
  });

  it("is idle until an answer is on the wire", () => {
    expect(html).toContain('aria-busy="false"');
    expect(render(asked([DATABASE], { sending: true }))).toContain('aria-busy="true"');
  });

  it("uses no raw colour: semantic utilities only", () => {
    expect(html).not.toMatch(/#[0-9a-fA-F]{3,8}\b/);
  });
});

describe("one question's block", () => {
  const html = render(asked([DATABASE]));

  it("shows the header as a chip and the question text", () => {
    expect(html).toMatch(/data-question-role="header"[^>]*>Database</);
    expect(html).toMatch(/data-question-role="text"[^>]*>Which database should the project use\?</);
  });

  it("offers the options as a radio group named by the question, each reachable by its label text", () => {
    expect(html).toContain('role="radiogroup"');
    expect(count(html, 'type="radio"')).toBe(3);
    expect(count(html, 'type="checkbox"')).toBe(0);
    for (const label of ["SQLite", "Postgres", "DuckDB"]) {
      expect(html).toMatch(new RegExp(`id="[^"]*-o\\d"[^>]*>${label}</span>`));
    }
    // Every radio is named by its label's own element (`aria-labelledby`), not by the description
    // beside it, so `getByRole("radio", { name: "Postgres" })` finds exactly one.
    expect(count(html, "aria-labelledby=")).toBe(3 + 1); // three radios, plus the group itself.
  });

  it("shows an option's description in the muted text style, and none where there is none", () => {
    expect(html).toMatch(/class="[^"]*text-muted[^"]*"[^>]*>One file, no server to run\.</);
    expect(html).toMatch(/class="[^"]*text-muted[^"]*"[^>]*>A server, built for several writers\.</);
    expect(count(html, "-description")).toBe(2 + 2); // two descriptions, each an id and an `aria-describedby`.
  });

  it("ends in an Other row whose text field is named 'other answer for question 1'", () => {
    expect(html).toContain(">Other<");
    expect(html).toContain('aria-label="other answer for question 1"');
    expect(html).toMatch(/<input[^>]*type="text"[^>]*aria-label="other answer for question 1"|<input[^>]*aria-label="other answer for question 1"[^>]*type="text"/);
  });

  it("starts with nothing picked", () => {
    expect(html).not.toContain("checked");
  });

  it("a question without a header has no chip", () => {
    expect(render(asked([CHECKS]))).not.toContain('data-question-role="header"');
  });
});

describe("a multiple-choice question and several questions on one card", () => {
  const html = render(asked([DATABASE, CHECKS]));

  it("uses checkboxes in a plain group where the model said `multiple`, radios where it did not", () => {
    expect(count(html, 'type="radio"')).toBe(3);
    expect(count(html, 'type="checkbox"')).toBe(2);
    expect(count(html, 'role="radiogroup"')).toBe(1);
    expect(count(html, 'role="group"')).toBe(1);
  });

  it("puts every question on the one card, each with its own numbered Other field", () => {
    expect(count(html, 'data-testid="question-card"')).toBe(1);
    expect(count(html, "data-question-index=")).toBe(2);
    expect(html).toContain('aria-label="other answer for question 1"');
    expect(html).toContain('aria-label="other answer for question 2"');
  });

  it("gives each question's options their own group name, so two questions' radios can never merge into one choice", () => {
    const two = render(asked([DATABASE, { ...DATABASE, question: "And the cache?" }]));
    const names = [...two.matchAll(/<input[^>]*type="radio"[^>]*>/g)].map((m) => /name="([^"]+)"/.exec(m[0])?.[1]);
    expect(names).toHaveLength(6);
    expect(names.slice(0, 3)).toEqual([names[0], names[0], names[0]]);
    expect(names.slice(3)).toEqual([names[3], names[3], names[3]]);
    expect(names[0]).not.toBe(names[3]);
  });
});

describe("the buttons", () => {
  it("are named Send and Skip, Send is the form's submit and Skip is not", () => {
    const html = render(asked([DATABASE]));
    expect(buttonTag(html, "Send")).toContain('type="submit"');
    expect(buttonTag(html, "Skip")).toContain('type="button"');
  });

  it("start as Send disabled (nothing is answered yet) and Skip enabled", () => {
    const html = render(asked([DATABASE]));
    expect(buttonTag(html, "Send")).toContain('disabled=""');
    expect(buttonTag(html, "Skip")).not.toContain('disabled=""');
  });

  it("Send is the one accent-filled primary", () => {
    const html = render(asked([DATABASE]));
    expect(buttonTag(html, "Send")).toContain("bg-accent text-on-accent");
    expect(buttonTag(html, "Skip")).not.toContain("bg-accent");
  });

  it("both hold still while an answer is on the wire, and the inputs with them", () => {
    const html = render(asked([DATABASE], { sending: true }));
    expect(buttonTag(html, "Send")).toContain('disabled=""');
    expect(buttonTag(html, "Skip")).toContain('disabled=""');
    expect(count(html, 'disabled=""')).toBe(2 + 3 + 1); // both buttons, three radios, the Other field.
  });
});

describe("a refusal", () => {
  it("shows the server's words in an alert on the card, with the buttons live again", () => {
    const html = render(asked([DATABASE], { error: "question/respond: answer 1 names no offered option" }));
    expect(html).toMatch(/role="alert"[^>]*data-question-role="error"[^>]*>question\/respond: answer 1 names no offered option</);
    expect(buttonTag(html, "Skip")).not.toContain('disabled=""');
  });

  it("shows no alert when there is nothing to say", () => {
    expect(render(asked([DATABASE]))).not.toContain('role="alert"');
  });
});

describe("everything the model wrote is sanitized before it is drawn", () => {
  const hostile: QuestionPrompt = {
    question: "Delete ‮everything‬?",
    header: "A​B",
    options: [
      { label: "Yes‮", description: "really\u0007" },
      { label: "No", description: null },
    ],
    multiple: false,
  };

  it("escapes bidi, zero-width and control characters in the header, question, labels and descriptions", () => {
    const html = render(asked([hostile], { error: "bad ‮ answer" }));
    for (const raw of ["‮", "‬", "​", "\u0007"]) {
      expect(html.includes(raw), JSON.stringify(raw)).toBe(false);
    }
    expect(html).toContain("⟨U+202E⟩");
    expect(html).toContain("⟨U+200B⟩");
    expect(html).toContain("⟨U+0007⟩");
  });
});

describe("digitForKeyEvent -- which keydown picks an option", () => {
  function key(overrides: Partial<QuestionKeyEvent> & { readonly key: string }): QuestionKeyEvent {
    return { ctrlKey: false, metaKey: false, altKey: false, repeat: false, isComposing: false, defaultPrevented: false, target: null, ...overrides };
  }

  /** A plain object shaped like the DOM node a keydown was aimed at (`isEditableTarget` reads
   * `tagName`, `type`, `isContentEditable` and `getAttribute`). */
  function node(tagName: string, type?: string): EventTarget {
    return { tagName, ...(type === undefined ? {} : { type }), getAttribute: () => null } as unknown as EventTarget;
  }

  it("1 to 9 are digits, and nothing else is -- Escape and 0 included", () => {
    for (let digit = 1; digit <= 9; digit += 1) {
      expect(digitForKeyEvent(key({ key: String(digit) }))).toBe(digit);
    }
    for (const other of ["0", "Escape", "Enter", "a", "10", "", " ", "!", "Tab"]) {
      expect(digitForKeyEvent(key({ key: other })), JSON.stringify(other)).toBeNull();
    }
  });

  it("a key typed into a text field is typing, not a choice: input, textarea, select, contenteditable", () => {
    expect(digitForKeyEvent(key({ key: "2", target: node("INPUT", "text") }))).toBeNull();
    expect(digitForKeyEvent(key({ key: "2", target: node("INPUT", "search") }))).toBeNull();
    expect(digitForKeyEvent(key({ key: "2", target: node("TEXTAREA") }))).toBeNull();
    expect(digitForKeyEvent(key({ key: "2", target: node("SELECT") }))).toBeNull();
  });

  it("a key aimed at a radio, a checkbox, a button or the page itself still chooses", () => {
    expect(digitForKeyEvent(key({ key: "2", target: node("INPUT", "radio") }))).toBe(2);
    expect(digitForKeyEvent(key({ key: "2", target: node("INPUT", "checkbox") }))).toBe(2);
    expect(digitForKeyEvent(key({ key: "2", target: node("BUTTON") }))).toBe(2);
    expect(digitForKeyEvent(key({ key: "2", target: node("BODY") }))).toBe(2);
    expect(digitForKeyEvent(key({ key: "2", target: null }))).toBe(2);
  });

  it("a modifier chord belongs to the browser and the OS: Ctrl, Cmd and Alt never choose, Shift may", () => {
    expect(digitForKeyEvent(key({ key: "1", ctrlKey: true }))).toBeNull();
    expect(digitForKeyEvent(key({ key: "1", metaKey: true }))).toBeNull();
    expect(digitForKeyEvent(key({ key: "1", altKey: true }))).toBeNull();
    // Some layouts need Shift for the digit row, and `event.key` is then the digit itself.
    expect(digitForKeyEvent({ ...key({ key: "1" }), shiftKey: true } as QuestionKeyEvent)).toBe(1);
  });

  it("a held key, a key mid-composition and a key something else already handled never choose", () => {
    expect(digitForKeyEvent(key({ key: "1", repeat: true }))).toBeNull();
    expect(digitForKeyEvent(key({ key: "1", isComposing: true }))).toBeNull();
    expect(digitForKeyEvent(key({ key: "1", defaultPrevented: true }))).toBeNull();
  });
});
