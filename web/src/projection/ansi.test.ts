import { describe, expect, it } from "vitest";

import { CURSOR_CONTROL_NOTICE, renderAnsi } from "./ansi";

describe("renderAnsi", () => {
  it("renders plain text as one line with one segment", () => {
    const result = renderAnsi("hello");
    expect(result.lines).toHaveLength(1);
    expect(result.lines[0]?.segments.map((s) => s.text)).toEqual(["hello"]);
    expect(result.cursorControlCount).toBe(0);
  });

  it("splits on newlines into separate lines", () => {
    const result = renderAnsi("a\nb\nc");
    expect(result.lines.map((l) => l.segments.map((s) => s.text).join(""))).toEqual(["a", "b", "c"]);
  });

  it("collapses \\r-separated segments within a line to the last one", () => {
    const result = renderAnsi("first\rsecond\rthird");
    expect(result.lines).toHaveLength(1);
    expect(result.lines[0]?.segments.map((s) => s.text).join("")).toBe("third");
  });

  it("carries color information through from an SGR sequence", () => {
    const result = renderAnsi("\x1b[31mred\x1b[0m");
    const colored = result.lines[0]?.segments.find((s) => s.text === "red");
    expect(colored?.fg).not.toBeNull();
  });

  it("strips a cursor-control sequence and counts it, appending the honest caveat line", () => {
    const result = renderAnsi("\x1b[2Kcleared");
    expect(result.cursorControlCount).toBe(1);
    expect(result.lines[0]?.segments.map((s) => s.text).join("")).toBe("cleared");
    const last = result.lines[result.lines.length - 1];
    expect(last?.segments[0]?.text).toBe(CURSOR_CONTROL_NOTICE);
  });

  it("does not append the caveat line when no cursor control was present", () => {
    const result = renderAnsi("plain\ntext");
    expect(result.lines.some((l) => l.segments.some((s) => s.text === CURSOR_CONTROL_NOTICE))).toBe(false);
  });

  it("counts multiple cursor-control sequences", () => {
    const result = renderAnsi("\x1b[2K\x1b[1Amoved twice");
    expect(result.cursorControlCount).toBe(2);
  });
});
