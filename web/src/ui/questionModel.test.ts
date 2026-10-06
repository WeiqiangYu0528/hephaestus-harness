import { describe, expect, it } from "vitest";

import type { QuestionPrompt } from "../wire/generated/QuestionPrompt";
import { answersOf, canSend, chooseByDigit, chooseOption, firstUnanswered, initialDrafts, isAnswered, isOtherSelected, typeOther } from "./questionModel";

function single(question: string, labels: readonly string[] = ["SQLite", "Postgres", "DuckDB"]): QuestionPrompt {
  return { question, header: null, options: labels.map((label) => ({ label, description: null })), multiple: false };
}

function multiple(question: string, labels: readonly string[] = ["Tests", "Docs", "Types"]): QuestionPrompt {
  return { ...single(question, labels), multiple: true };
}

describe("single choice", () => {
  const questions = [single("Which database?")];

  it("picking an option selects it, and picking another replaces it", () => {
    const first = chooseOption(questions, initialDrafts(questions), 0, 0);
    expect(first[0]?.picked).toEqual([0]);
    const second = chooseOption(questions, first, 0, 2);
    expect(second[0]?.picked).toEqual([2]);
  });

  it("picking the option that is already picked leaves it picked: a radio does not toggle off", () => {
    const first = chooseOption(questions, initialDrafts(questions), 0, 1);
    expect(chooseOption(questions, first, 0, 1)[0]?.picked).toEqual([1]);
  });

  it("an option that does not exist changes nothing", () => {
    const drafts = initialDrafts(questions);
    expect(chooseOption(questions, drafts, 0, 3)).toBe(drafts);
    expect(chooseOption(questions, drafts, 0, -1)).toBe(drafts);
    expect(chooseOption(questions, drafts, 5, 0)).toBe(drafts);
  });

  it("picking an option empties the Other text, so what is on screen is what is sent", () => {
    const typed = typeOther(questions, initialDrafts(questions), 0, "something else");
    const picked = chooseOption(questions, typed, 0, 0);
    expect(picked[0]).toEqual({ picked: [0], other: "" });
    expect(answersOf(questions, picked)).toEqual([{ selected: ["SQLite"], text: null }]);
  });
});

describe("multiple choice", () => {
  const questions = [multiple("Which checks?")];

  it("picking toggles: two on, one off", () => {
    let drafts = initialDrafts(questions);
    drafts = chooseOption(questions, drafts, 0, 2);
    drafts = chooseOption(questions, drafts, 0, 0);
    expect(drafts[0]?.picked).toEqual([0, 2]);
    drafts = chooseOption(questions, drafts, 0, 2);
    expect(drafts[0]?.picked).toEqual([0]);
    drafts = chooseOption(questions, drafts, 0, 0);
    expect(drafts[0]?.picked).toEqual([]);
    expect(isAnswered(drafts[0] ?? { picked: [], other: "" })).toBe(false);
  });

  it("picking keeps the Other text: the answer is the labels and the text together", () => {
    let drafts = typeOther(questions, initialDrafts(questions), 0, "and a changelog");
    drafts = chooseOption(questions, drafts, 0, 1);
    expect(drafts[0]).toEqual({ picked: [1], other: "and a changelog" });
    expect(answersOf(questions, drafts)).toEqual([{ selected: ["Docs"], text: "and a changelog" }]);
  });
});

describe("Other", () => {
  it("typing in it selects it, and clearing it deselects it", () => {
    const questions = [single("Which database?")];
    const empty = initialDrafts(questions);
    expect(isOtherSelected(empty[0] ?? { picked: [], other: "" })).toBe(false);

    const typed = typeOther(questions, empty, 0, "Mongo");
    expect(isOtherSelected(typed[0] ?? { picked: [], other: "" })).toBe(true);
    expect(canSend(typed)).toBe(true);

    const cleared = typeOther(questions, typed, 0, "");
    expect(isOtherSelected(cleared[0] ?? { picked: [], other: "" })).toBe(false);
    expect(canSend(cleared)).toBe(false);
  });

  it("text that is only whitespace does not select it", () => {
    const questions = [single("Which database?")];
    const typed = typeOther(questions, initialDrafts(questions), 0, "   \t ");
    expect(isOtherSelected(typed[0] ?? { picked: [], other: "" })).toBe(false);
    expect(canSend(typed)).toBe(false);
  });

  it("in a single choice, typing replaces the picked option; blank text does not", () => {
    const questions = [single("Which database?")];
    const picked = chooseOption(questions, initialDrafts(questions), 0, 1);
    expect(typeOther(questions, picked, 0, "   ")[0]?.picked).toEqual([1]);
    expect(typeOther(questions, picked, 0, "Mongo")[0]).toEqual({ picked: [], other: "Mongo" });
  });

  it("in a multiple choice, typing keeps the picked options", () => {
    const questions = [multiple("Which checks?")];
    const picked = chooseOption(questions, initialDrafts(questions), 0, 1);
    expect(typeOther(questions, picked, 0, "more")[0]).toEqual({ picked: [1], other: "more" });
  });

  it("typing in one question leaves the others alone", () => {
    const questions = [single("First?"), single("Second?")];
    const drafts = typeOther(questions, initialDrafts(questions), 1, "mine");
    expect(drafts[0]).toEqual({ picked: [], other: "" });
    expect(drafts[1]).toEqual({ picked: [], other: "mine" });
  });
});

describe("canSend", () => {
  it("is false with no questions at all", () => {
    expect(canSend([])).toBe(false);
  });

  it("is false until EVERY question has an option or some text", () => {
    const questions = [single("First?"), multiple("Second?"), single("Third?")];
    let drafts = initialDrafts(questions);
    expect(canSend(drafts)).toBe(false);
    drafts = chooseOption(questions, drafts, 0, 0);
    expect(canSend(drafts)).toBe(false);
    drafts = chooseOption(questions, drafts, 1, 2);
    expect(canSend(drafts)).toBe(false);
    drafts = typeOther(questions, drafts, 2, "my own");
    expect(canSend(drafts)).toBe(true);
  });

  it("goes back to false when an answer is taken away again", () => {
    const questions = [multiple("Which checks?")];
    const picked = chooseOption(questions, initialDrafts(questions), 0, 0);
    expect(canSend(picked)).toBe(true);
    expect(canSend(chooseOption(questions, picked, 0, 0))).toBe(false);
  });
});

describe("answersOf", () => {
  it("lists the chosen labels in OPTION order, whatever order they were picked in", () => {
    const questions = [multiple("Which checks?", ["Tests", "Docs", "Types", "Lint"])];
    let drafts = initialDrafts(questions);
    for (const option of [3, 0, 2]) {
      drafts = chooseOption(questions, drafts, 0, option);
    }
    expect(answersOf(questions, drafts)).toEqual([{ selected: ["Tests", "Types", "Lint"], text: null }]);
  });

  it("does not trust the draft's own order: labels are sorted into option order here too", () => {
    const questions = [multiple("Which checks?", ["Tests", "Docs", "Types", "Lint"])];
    expect(answersOf(questions, [{ picked: [3, 0, 2], other: "" }])).toEqual([{ selected: ["Tests", "Types", "Lint"], text: null }]);
  });

  it("an index past the options is dropped rather than printed as undefined", () => {
    const questions = [multiple("Which checks?", ["Tests", "Docs"])];
    expect(answersOf(questions, [{ picked: [1, 7], other: "" }])).toEqual([{ selected: ["Docs"], text: null }]);
  });

  it("trims the text, and sends null when there is none", () => {
    const questions = [single("First?"), single("Second?")];
    let drafts = initialDrafts(questions);
    drafts = typeOther(questions, drafts, 0, "  \n spaced out \t ");
    drafts = chooseOption(questions, drafts, 1, 1);
    expect(answersOf(questions, drafts)).toEqual([
      { selected: [], text: "spaced out" },
      { selected: ["Postgres"], text: null },
    ]);
  });

  it("an empty or blank Other field is null, never an empty string", () => {
    const questions = [multiple("Which checks?")];
    let drafts = chooseOption(questions, initialDrafts(questions), 0, 0);
    expect(answersOf(questions, drafts)[0]?.text).toBeNull();
    drafts = typeOther(questions, drafts, 0, "   ");
    expect(answersOf(questions, drafts)[0]?.text).toBeNull();
  });

  it("has one answer per question, in the order the questions were asked", () => {
    const questions = [single("A?"), multiple("B?"), single("C?")];
    let drafts = initialDrafts(questions);
    drafts = chooseOption(questions, drafts, 2, 0);
    drafts = chooseOption(questions, drafts, 0, 2);
    drafts = chooseOption(questions, drafts, 1, 1);
    expect(answersOf(questions, drafts).map((answer) => answer.selected)).toEqual([["DuckDB"], ["Docs"], ["SQLite"]]);
  });
});

describe("firstUnanswered and the digit shortcut", () => {
  const questions = [single("First?"), single("Second?", ["Yes", "No"]), multiple("Third?")];

  it("a digit picks that option of the first unanswered question, then the next question's", () => {
    let drafts = initialDrafts(questions);
    expect(firstUnanswered(drafts)).toBe(0);
    drafts = chooseByDigit(questions, drafts, 2);
    expect(drafts[0]?.picked).toEqual([1]);
    expect(firstUnanswered(drafts)).toBe(1);
    drafts = chooseByDigit(questions, drafts, 1);
    expect(drafts[1]?.picked).toEqual([0]);
    expect(firstUnanswered(drafts)).toBe(2);
  });

  it("a digit past the options of that question does nothing", () => {
    const drafts = chooseByDigit(questions, initialDrafts(questions), 1);
    const after = chooseByDigit(questions, drafts, 4);
    expect(after).toBe(drafts);
  });

  it("with every question answered a digit does nothing", () => {
    let drafts = initialDrafts(questions);
    drafts = chooseByDigit(questions, drafts, 1);
    drafts = chooseByDigit(questions, drafts, 1);
    drafts = chooseByDigit(questions, drafts, 3);
    expect(firstUnanswered(drafts)).toBeNull();
    expect(chooseByDigit(questions, drafts, 2)).toBe(drafts);
  });

  it("a question answered by typed text counts as answered", () => {
    const drafts = typeOther(questions, initialDrafts(questions), 0, "mine");
    expect(firstUnanswered(drafts)).toBe(1);
  });
});
