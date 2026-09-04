// `ui/scrollFollow.ts`'s decision, pinned with no DOM at all (Global Constraint 13 --
// `vitest.config.ts`'s `environment: "node"`, no `HTMLElement` exists at layer 1). The MARKUP
// (`data-jump-latest`, the scroll container's `onScroll`/effect wiring) is
// `ui/Transcript.tsx`'s own territory and Playwright's to verify end to end; everything that
// decides WHETHER to scroll and WHETHER to show the affordance is this file, and this test
// exercises it directly -- the same split `heat.test.ts` already applies to `ui/heat.ts`.
import { describe, expect, it } from "vitest";

import { AUTO_SCROLL_NEAR_BOTTOM_PX } from "../constants";
import type { ChatItem } from "../runtime/store";
import type { Seq } from "../wire/generated/Seq";
import { followDecision, isNearBottom, shouldShowJumpToLatest, transcriptContentSignal } from "./scrollFollow";

describe("followDecision -- the standard chat behaviour", () => {
  it("holds when nothing arrived, regardless of scroll position", () => {
    expect(followDecision({ atBottom: true, userScrolledUp: false, newItemsArrived: false, visible: true })).toBe("hold");
    expect(followDecision({ atBottom: false, userScrolledUp: true, newItemsArrived: false, visible: true })).toBe("hold");
  });

  it("follows to the bottom when new content arrives and the reader is at/near the bottom", () => {
    expect(followDecision({ atBottom: true, userScrolledUp: false, newItemsArrived: true, visible: true })).toBe("scroll_to_bottom");
  });

  it("follows on a fresh mount -- 'never scrolled' reads the same as 'at the bottom' (session switch / first load)", () => {
    // The honest default `FollowStatus.atBottom` doc names: before any measurement, `atBottom`
    // starts `true` and `userScrolledUp` starts `false` -- this is that exact shape.
    expect(followDecision({ atBottom: true, userScrolledUp: false, newItemsArrived: true, visible: true })).toBe("scroll_to_bottom");
  });

  it("does NOT yank the reader down when they scrolled up and away", () => {
    expect(followDecision({ atBottom: false, userScrolledUp: true, newItemsArrived: true, visible: true })).toBe("hold");
  });

  it("atBottom wins over a stale userScrolledUp flag -- a manual return to the bottom resumes following immediately", () => {
    expect(followDecision({ atBottom: true, userScrolledUp: true, newItemsArrived: true, visible: true })).toBe("scroll_to_bottom");
  });

  it("a false userScrolledUp with atBottom false still follows -- 'has never scrolled' covers a momentary measurement gap too", () => {
    expect(followDecision({ atBottom: false, userScrolledUp: false, newItemsArrived: true, visible: true })).toBe("scroll_to_bottom");
  });

  it("DEFENSIVE: the exact state observed in the wild (coordinator's in-product report) -- a reader who never scrolled, `atBottom` momentarily reading false because the arrival just made the container taller than the viewport, two turns' worth of content arrived -- must scroll, not hold. This decision was never wrong (it is the same case the test immediately above already proves); the defect was that `ui/Transcript.tsx` never called `followDecision` at all after the first turn, because its arrival effect depended on `items`' own array identity and `ChatLog.items()` (`projection/chat.ts`) hands back the SAME mutated array forever -- `transcriptContentSignal`'s own describe block below pins that half.", () => {
    expect(followDecision({ atBottom: false, userScrolledUp: false, newItemsArrived: true, visible: true })).toBe("scroll_to_bottom");
  });

  // Fix pass (observability.md §4.1, the view-switch defect): `visible: false` must win over
  // EVERY other input, checked before `newItemsArrived` even (`followDecision`'s own doc) -- a
  // hidden transcript (the inactive one of the two `ui/App.tsx` now keeps mounted across a view
  // switch) must never scroll itself off the back of an arrival that happened while the Trace tab
  // was showing, regardless of how "at the bottom" or "never scrolled" its stale `atBottom`/
  // `userScrolledUp` readings claim to be.
  it("holds when not visible, even though every other input alone would say scroll_to_bottom", () => {
    expect(followDecision({ atBottom: true, userScrolledUp: false, newItemsArrived: true, visible: false })).toBe("hold");
    expect(followDecision({ atBottom: false, userScrolledUp: false, newItemsArrived: true, visible: false })).toBe("hold");
  });

  it("visible: true is the honest default shape -- unchanged behaviour once the transcript is on screen again", () => {
    expect(followDecision({ atBottom: false, userScrolledUp: true, newItemsArrived: true, visible: true })).toBe("hold");
  });
});

describe("transcriptContentSignal -- a comparable primitive for a chat log whose array reference never changes", () => {
  const userItem = (text: string, seq: number): ChatItem => ({ kind: "user", text, echo: "confirmed", images: [], seq: seq as Seq });
  const streamingItem = (thinking: string, text: string): ChatItem => ({
    kind: "streaming",
    step: { turn: 0 as never, step: 0 },
    thinking,
    text,
  });

  it("is stable across two calls when nothing changed", () => {
    const items: ChatItem[] = [userItem("hello", 1)];
    expect(transcriptContentSignal(items)).toBe(transcriptContentSignal(items));
  });

  it("reports a distinct signal for an empty transcript", () => {
    expect(transcriptContentSignal([])).toBe("0:");
  });

  it("DEFENSIVE, reproduces the actual defect's shape: `ChatLog.items()`'s own contract is ONE array object, mutated in place by `.push()`, NEVER reassigned (`projection/chat.ts`'s `itemsArr`/`push()`) -- so the array reference a caller holds is identical before and after a real arrival. A signal keyed on that reference alone (what `ui/Transcript.tsx` used to do: `useLayoutEffect(..., [items])`) would never change and would never re-fire the arrival effect after the first turn, which is exactly the bug the coordinator observed. This function must still report a NEW value even though `items === items` throughout.", () => {
    const items: ChatItem[] = [userItem("first turn", 1)];
    const before = transcriptContentSignal(items);
    const sameArrayReference = items;

    // Mimics `ChatLog.push` verbatim: mutate the SAME array in place, never reassign it.
    items.push(userItem("second turn", 2));

    expect(items).toBe(sameArrayReference); // the reference truly never changed...
    expect(transcriptContentSignal(items)).not.toBe(before); // ...but the signal still moved.
  });

  it("DEFENSIVE: also catches the tail item growing in place with `items.length` unchanged -- a streaming delta (`ChatLog.appendDelta`'s own `this.itemsArr[index] = { ...item, text: item.text + fragment }`), the case candidate (d) names.", () => {
    const items: ChatItem[] = [streamingItem("", "")];
    const before = transcriptContentSignal(items);

    // Mimics `appendDelta`: replace the LAST element in place with more content; the array's own
    // `.length` never changes, only what is at the tail index.
    items[items.length - 1] = streamingItem("thinking so far", "the answer so ");
    const afterFirstDelta = transcriptContentSignal(items);
    expect(afterFirstDelta).not.toBe(before);

    items[items.length - 1] = streamingItem("thinking so far", "the answer so far, more");
    const afterSecondDelta = transcriptContentSignal(items);
    expect(afterSecondDelta).not.toBe(afterFirstDelta);
  });

  it("changes when a new item is appended even by a caller that keeps handing back the same array (App.tsx's own `state.chat.items()` shape)", () => {
    const items: ChatItem[] = [userItem("a", 1)];
    const first = transcriptContentSignal(items);
    items.push(userItem("b", 2));
    const second = transcriptContentSignal(items);
    items.push(userItem("c", 3));
    const third = transcriptContentSignal(items);
    expect(new Set([first, second, third]).size).toBe(3);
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
