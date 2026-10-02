import { describe, expect, it } from "vitest";

import type { ContentBlock } from "../wire/generated/ContentBlock";
import { PREVIEW_LINES, SUMMARY_MAX_CHARS, argsSummary, previewOf, textOf, truncateSummary } from "./tools";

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
