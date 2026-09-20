import { describe, expect, it } from "vitest";

import { SESSION_STATUS_LABEL, TRACE_VIEWS, nextTraceView } from "./StatusBar";

describe("SESSION_STATUS_LABEL (spec §6.2's own vocabulary, widened to six by concurrent-turns-plan.md Task 10)", () => {
  it("names exactly the six states, no seventh, no dropped one", () => {
    expect(Object.keys(SESSION_STATUS_LABEL).sort()).toEqual(["approval", "failed", "input", "monitoring", "ready", "working"].sort());
  });

  it("uses the spec's own words verbatim", () => {
    expect(SESSION_STATUS_LABEL.approval).toBe("needs approval");
    expect(SESSION_STATUS_LABEL.input).toBe("needs input");
    expect(SESSION_STATUS_LABEL.working).toBe("working");
    expect(SESSION_STATUS_LABEL.failed).toBe("failed");
    expect(SESSION_STATUS_LABEL.monitoring).toBe("monitoring");
    expect(SESSION_STATUS_LABEL.ready).toBe("ready");
  });
});

// observability-plan.md Task 6 (observability.md §4.1, §4.9): the tab strip's own keyboard
// model, tested with no DOM at all -- `nextTraceView` IS the model; `ui/StatusBar.tsx`'s
// `ViewTabs` component is a thin wrapper that calls it and moves focus, nothing this file's
// no-jsdom rule can (or needs to) reach.
describe("TRACE_VIEWS (observability.md §4.1's own two-item vocabulary)", () => {
  it("names exactly transcript and trace, in that order (Transcript first, per the leading-edge tab strip)", () => {
    expect(TRACE_VIEWS).toEqual(["transcript", "trace"]);
  });
});

describe("nextTraceView (the tab strip's keyboard model: WAI-ARIA APG automatic activation)", () => {
  it("ArrowRight from transcript moves to trace", () => {
    expect(nextTraceView("transcript", "ArrowRight")).toBe("trace");
  });

  it("ArrowLeft from trace moves to transcript", () => {
    expect(nextTraceView("trace", "ArrowLeft")).toBe("transcript");
  });

  it("wraps: ArrowRight from the last tab returns to the first", () => {
    expect(nextTraceView("trace", "ArrowRight")).toBe("transcript");
  });

  it("wraps the other way: ArrowLeft from the first tab returns to the last", () => {
    expect(nextTraceView("transcript", "ArrowLeft")).toBe("trace");
  });

  it("is null for any key that is not ArrowLeft/ArrowRight -- the caller leaves it unhandled", () => {
    expect(nextTraceView("transcript", "Enter")).toBeNull();
    expect(nextTraceView("transcript", "Tab")).toBeNull();
    expect(nextTraceView("transcript", "ArrowUp")).toBeNull();
    expect(nextTraceView("transcript", "ArrowDown")).toBeNull();
    expect(nextTraceView("transcript", " ")).toBeNull();
  });
});
