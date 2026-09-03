// `ui/scrollFollow.ts`'s decision, pinned with no DOM at all (Global Constraint 13 --
// `vitest.config.ts`'s `environment: "node"`, no `HTMLElement` exists at layer 1). The MARKUP
// (`data-jump-latest`, the scroll container's `onScroll`/effect wiring) is
// `ui/Transcript.tsx`'s own territory and Playwright's to verify end to end; everything that
// decides WHETHER to scroll and WHETHER to show the affordance is this file, and this test
// exercises it directly -- the same split `heat.test.ts` already applies to `ui/heat.ts`.
import { describe, expect, it } from "vitest";

import { AUTO_SCROLL_NEAR_BOTTOM_PX } from "../constants";
import { followDecision, isNearBottom, shouldShowJumpToLatest } from "./scrollFollow";

describe("followDecision -- the standard chat behaviour", () => {
  it("holds when nothing arrived, regardless of scroll position", () => {
    expect(followDecision({ atBottom: true, userScrolledUp: false, newItemsArrived: false })).toBe("hold");
    expect(followDecision({ atBottom: false, userScrolledUp: true, newItemsArrived: false })).toBe("hold");
  });

  it("follows to the bottom when new content arrives and the reader is at/near the bottom", () => {
    expect(followDecision({ atBottom: true, userScrolledUp: false, newItemsArrived: true })).toBe("scroll_to_bottom");
  });

  it("follows on a fresh mount -- 'never scrolled' reads the same as 'at the bottom' (session switch / first load)", () => {
    // The honest default `FollowStatus.atBottom` doc names: before any measurement, `atBottom`
    // starts `true` and `userScrolledUp` starts `false` -- this is that exact shape.
    expect(followDecision({ atBottom: true, userScrolledUp: false, newItemsArrived: true })).toBe("scroll_to_bottom");
  });

  it("does NOT yank the reader down when they scrolled up and away", () => {
    expect(followDecision({ atBottom: false, userScrolledUp: true, newItemsArrived: true })).toBe("hold");
  });

  it("atBottom wins over a stale userScrolledUp flag -- a manual return to the bottom resumes following immediately", () => {
    expect(followDecision({ atBottom: true, userScrolledUp: true, newItemsArrived: true })).toBe("scroll_to_bottom");
  });

  it("a false userScrolledUp with atBottom false still follows -- 'has never scrolled' covers a momentary measurement gap too", () => {
    expect(followDecision({ atBottom: false, userScrolledUp: false, newItemsArrived: true })).toBe("scroll_to_bottom");
  });
});

describe("isNearBottom -- the ~48px threshold", () => {
  it("is near at exactly the threshold, and everything closer", () => {
    expect(isNearBottom(0)).toBe(true);
    expect(isNearBottom(1)).toBe(true);
    expect(isNearBottom(AUTO_SCROLL_NEAR_BOTTOM_PX)).toBe(true);
  });

  it("is not near one pixel past the threshold", () => {
    expect(isNearBottom(AUTO_SCROLL_NEAR_BOTTOM_PX + 1)).toBe(false);
    expect(isNearBottom(500)).toBe(false);
  });

  it("treats a negative distance (defensive only) as still at the bottom, never a distinct state", () => {
    expect(isNearBottom(-10)).toBe(true);
  });
});

describe("shouldShowJumpToLatest -- appears only after a REAL scroll-away, disappears at the bottom", () => {
  it("is hidden on a fresh mount, before any scroll has happened", () => {
    expect(shouldShowJumpToLatest({ atBottom: true, userScrolledUp: false })).toBe(false);
  });

  it("is hidden even if atBottom momentarily misreads false on first layout, as long as nothing was ever scrolled", () => {
    expect(shouldShowJumpToLatest({ atBottom: false, userScrolledUp: false })).toBe(false);
  });

  it("appears once the reader has scrolled away from the bottom", () => {
    expect(shouldShowJumpToLatest({ atBottom: false, userScrolledUp: true })).toBe(true);
  });

  it("disappears the instant the reader is back at the bottom, even if userScrolledUp has not been cleared yet", () => {
    expect(shouldShowJumpToLatest({ atBottom: true, userScrolledUp: true })).toBe(false);
  });
});
