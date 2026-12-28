import { describe, expect, it } from "vitest";

import type { ContentBlock } from "../wire/generated/ContentBlock";
import { PREVIEW_LINES, SUMMARY_MAX_CHARS, argsSummary, cardSummary, partialSearch, splitOutput, previewOf, textOf, truncateSummary } from "./tools";

function text(t: string): ContentBlock {
  return { type: "text", text: t };
}

describe("truncateSummary", () => {
  it("flattens newlines to the ⏎ marker", () => {
    expect(truncateSummary("a\nb\nc")).toBe("a ⏎ b ⏎ c");
  });

  it("leaves short text untouched", () => {
    expect(truncateSummary("short")).toBe("short");
  });

  it("truncates to SUMMARY_MAX_CHARS plus an ellipsis, so the max rendered length is 61", () => {
    const long = "x".repeat(SUMMARY_MAX_CHARS + 20);
    const out = truncateSummary(long);
    expect(out.length).toBe(SUMMARY_MAX_CHARS + 1);
    expect(out.endsWith("…")).toBe(true);
  });
});

describe("argsSummary", () => {
  it("picks bash's command", () => {
    expect(argsSummary("bash", { command: "cargo test" })).toBe("cargo test");
  });

  it("picks read/write/edit's path", () => {
    expect(argsSummary("read", { path: "/a" })).toBe("/a");
    expect(argsSummary("write", { path: "/b" })).toBe("/b");
    expect(argsSummary("edit", { path: "/c" })).toBe("/c");
  });

  it("picks webfetch's url, verbatim", () => {
    expect(argsSummary("webfetch", { url: "https://example.com/docs?page=2#top" })).toBe("https://example.com/docs?page=2#top");
  });

  it("falls back to compact JSON for a webfetch call whose url is missing or not a string", () => {
    expect(argsSummary("webfetch", { notUrl: "x" })).toBe('{"notUrl":"x"}');
    expect(argsSummary("webfetch", { url: 42 })).toBe('{"url":42}');
    expect(argsSummary("webfetch", { url: null })).toBe('{"url":null}');
    expect(argsSummary("webfetch", { url: ["https://example.com"] })).toBe('{"url":["https://example.com"]}');
    expect(argsSummary("webfetch", {})).toBe("");
    expect(argsSummary("webfetch", null)).toBe("");
  });

  it("only webfetch takes the url arm: any other tool's url argument is just JSON", () => {
    expect(argsSummary("grep", { url: "https://example.com" })).toBe('{"url":"https://example.com"}');
    expect(argsSummary("bash", { url: "https://example.com" })).toBe('{"url":"https://example.com"}');
  });

  it("truncates a long webfetch url like any other summary, so a card's summary stays one short line", () => {
    const url = `https://example.com/${"a".repeat(SUMMARY_MAX_CHARS)}`;
    expect(argsSummary("webfetch", { url })).toBe(`${url.slice(0, SUMMARY_MAX_CHARS)}…`);
  });

  // docs/design/websearch.md: the query is the thing a person scans a `websearch` card for, so the
  // card shows it, not `{"query":"..."}`. `webfetch`'s shape and the same ~60-char budget; the
  // approval card, not this summary, is where the whole query is shown. Mirrors the `"websearch"`
  // arm added to `args_summary` in `crates/tui/src/chat.rs`.
  it("picks websearch's query, verbatim", () => {
    expect(argsSummary("websearch", { query: "rust ownership rules" })).toBe("rust ownership rules");
    expect(argsSummary("websearch", { query: '"exact phrase" site:docs.rs', max_results: 3 })).toBe('"exact phrase" site:docs.rs');
  });

  it("flattens a multi-line websearch query to one line and truncates a long one like any other summary", () => {
    expect(argsSummary("websearch", { query: "two\nlines" })).toBe("two ⏎ lines");
    const query = "q".repeat(SUMMARY_MAX_CHARS + 20);
    expect(argsSummary("websearch", { query })).toBe(`${query.slice(0, SUMMARY_MAX_CHARS)}…`);
  });

  it("falls back to compact JSON for a websearch call whose query is missing or not a string", () => {
    expect(argsSummary("websearch", { max_results: 3 })).toBe('{"max_results":3}');
    expect(argsSummary("websearch", { query: 42 })).toBe('{"query":42}');
    expect(argsSummary("websearch", { query: null })).toBe('{"query":null}');
    expect(argsSummary("websearch", { query: ["rust"] })).toBe('{"query":["rust"]}');
    expect(argsSummary("websearch", {})).toBe("");
    expect(argsSummary("websearch", null)).toBe("");
  });

  it("only websearch takes the query arm: any other tool's query argument is just JSON", () => {
    expect(argsSummary("webfetch", { query: "rust" })).toBe('{"query":"rust"}');
    expect(argsSummary("grep", { query: "rust" })).toBe('{"query":"rust"}');
    expect(argsSummary("bash", { query: "rust" })).toBe('{"query":"rust"}');
  });

  // docs/design/ask-user.md: the question is the thing a person scans an `ask_user` card for, and
  // the generic arm's compact JSON is always cut with `…`, which this card's sanitizer flags as
  // non-ASCII on every question. Mirrors the `ask_user` arm added to `args_summary` in
  // `crates/tui/src/chat.rs`.
  it("picks ask_user's first question, which is plain ASCII when the question is", () => {
    const one = {
      questions: [{ question: "Which database should the project use?", header: "Database", options: [{ label: "SQLite" }, { label: "Postgres" }] }],
    };
    const summary = argsSummary("ask_user", one);
    expect(summary).toBe("Which database should the project use?");
    expect(/^[\x20-\x7e]*$/.test(summary)).toBe(true);
  });

  it("puts the count ahead of the first question when ask_user asks several", () => {
    const options = [{ label: "a" }, { label: "b" }];
    const many = {
      questions: [
        { question: "Which database?", options },
        { question: "Which cache?", options },
        { question: "Which queue?", options },
      ],
    };
    expect(argsSummary("ask_user", many)).toBe("3 questions: Which database?");
  });

  it("turns a question's line breaks into spaces rather than the ⏎ marker, and cuts it at the shared budget with the count included", () => {
    expect(argsSummary("ask_user", { questions: [{ question: "Pick one.\n\nBe quick about it." }] })).toBe("Pick one. Be quick about it.");
    const long = argsSummary("ask_user", { questions: [{ question: "q".repeat(SUMMARY_MAX_CHARS + 20) }, { question: "second" }] });
    expect(long).toBe(`2 questions: ${"q".repeat(SUMMARY_MAX_CHARS - "2 questions: ".length)}…`);
    expect(Array.from(long).length).toBe(SUMMARY_MAX_CHARS + 1);
  });

  it("falls back to compact JSON for an ask_user call with no usable first question", () => {
    expect(argsSummary("ask_user", { questions: [] })).toBe('{"questions":[]}');
    expect(argsSummary("ask_user", { questions: [{ question: 7 }] })).toBe('{"questions":[{"question":7}]}');
    expect(argsSummary("ask_user", { questions: [{ question: "  \n " }] })).toBe('{"questions":[{"question":"  \\n "}]}');
    expect(argsSummary("ask_user", { questions: "Which?" })).toBe('{"questions":"Which?"}');
    expect(argsSummary("ask_user", {})).toBe("");
    expect(argsSummary("ask_user", null)).toBe("");
  });

  it("only ask_user takes the question arm: any other tool's questions argument is just JSON", () => {
    expect(argsSummary("grep", { questions: [{ question: "Which?" }] })).toBe('{"questions":[{"question":"Which?"}]}');
  });

  it("falls back to compact JSON for an unknown tool name", () => {
    expect(argsSummary("grep", { pattern: "x" })).toBe('{"pattern":"x"}');
  });

  it("collapses {} and null args to the empty string", () => {
    expect(argsSummary("grep", {})).toBe("");
    expect(argsSummary("grep", null)).toBe("");
  });
});

describe("previewOf", () => {
  it("digests read to a bare line count", () => {
    expect(previewOf("read", [text("a\nb\nc")])).toEqual(["3 lines"]);
  });

  it("digests an empty read to zero lines, matching Rust's str::lines()", () => {
    expect(previewOf("read", [text("")])).toEqual(["0 lines"]);
  });

  it("shows the first PREVIEW_LINES lines plus a marker when longer", () => {
    const lines = Array.from({ length: PREVIEW_LINES + 2 }, (_, i) => `line${i}`);
    const preview = previewOf("bash", [text(lines.join("\n"))]);
    expect(preview).toEqual(["line0", "line1", "line2", "… (+2 more lines)"]);
  });

  it("shows every line with no marker when within the budget", () => {
    expect(previewOf("bash", [text("a\nb")])).toEqual(["a", "b"]);
  });
});

describe("textOf", () => {
  it("ignores thinking and image blocks", () => {
    const blocks: ContentBlock[] = [
      text("kept"),
      { type: "thinking", text: "hidden", signature: null },
      { type: "image", hash: "h" as never, mime: "image/png", width: 1, height: 1 },
    ];
    expect(textOf(blocks)).toBe("kept");
  });
});

describe("tool card source text", () => {
  it("keeps generated marks out of strict checks and counts a final newline once", () => {
    const ascii = "printf " + "x".repeat(90);
    const command = cardSummary("bash", { command: "first\n" + ascii });
    expect(command.summary).toMatch(/⏎ .*…$/);
    expect(command.summaryFlags?.nonAscii).toBe(false);
    const { preview, moreOutput } = splitOutput("a\nb\nc\nd\ne\n");
    expect(preview).toEqual(["a", "b", "c"]);
    expect(moreOutput).toMatchObject({ total: 5, text: "d\ne", flags: { nonAscii: false } });
    expect(splitOutput("a\nb\nc\n").moreOutput).toBeUndefined();
  });

  it("still flags a literal ellipsis or controls beyond either truncation boundary", () => {
    const command = cardSummary("bash", { command: "x".repeat(90) + "…\u200b" });
    expect(command.summaryFlags).toMatchObject({ zeroWidth: true, nonAscii: true });
    const { moreOutput } = splitOutput("x\ny\nz\n… (+8 more lines)\n\u202Efile");
    expect(moreOutput?.flags).toMatchObject({ nonAscii: true, bidi: true });
    expect(moreOutput?.text).toContain("⟨U+202E⟩file");
    expect(moreOutput?.text).not.toContain("\u202E");
  });
});

it("warns about partial searches even when the warning is below the preview", () => {
  const result = "a\nb\nc\nd\n[skipped 2 unreadable directories]";
  expect(partialSearch("glob", result)).toBe(true);
  expect(partialSearch("grep", "a\n[skipped 1 unreadable files]\n")).toBe(true);
  expect(partialSearch("grep", "[skipped 3 binary files]")).toBe(false);
  expect(partialSearch("bash", result)).toBe(false);
});
