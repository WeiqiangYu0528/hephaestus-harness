import { describe, expect, it } from "vitest";

import { eyebrowFor, formatDuration } from "./toolStats";

describe("eyebrowFor", () => {
  it("zero-pads a single-digit index to two digits, joined by an em dash", () => {
    expect(eyebrowFor(1, "bash")).toBe("01 — bash");
  });

  it("does not truncate an index past 99", () => {
    expect(eyebrowFor(123, "read")).toBe("123 — read");
  });
});

describe("formatDuration boundaries", () => {
  it("999ms stays plain milliseconds, just under the 1s cutover", () => {
    expect(formatDuration(999)).toBe("999ms");
  });

  it("exactly 1000ms is 1s, not 1000ms", () => {
    expect(formatDuration(1000)).toBe("1s");
  });

  it("59000ms is 59s, just under the 1m cutover", () => {
    expect(formatDuration(59_000)).toBe("59s");
  });

  it("exactly 60000ms is 1m00s, not 60s", () => {
    expect(formatDuration(60_000)).toBe("1m00s");
  });

  it("141000ms (2m21s) renders minutes unpadded, seconds zero-padded", () => {
    expect(formatDuration(141_000)).toBe("2m21s");
  });

  it("61 minutes crosses into hour format (1h01m), not 61m00s", () => {
    expect(formatDuration(61 * 60_000)).toBe("1h01m");
  });

  it("0ms renders as 0ms, not an empty string", () => {
    expect(formatDuration(0)).toBe("0ms");
  });
});
