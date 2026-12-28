// THE TRANSCRIPT'S FOLLOW-LIVE AUTO-SCROLL, PURE HALF (defect fix, coordinator's in-product
// review: "`ui/Transcript.tsx` has NO scroll handling at all... a session opened with history
// starts at the top, and new turns append below the fold"). The standard chat behaviour: the
// scroll container follows the live edge (scrolls to bottom) when new content arrives IF the
// reader was at/near the bottom already, or has never scrolled away from it; if the reader
// scrolled up to read history, arriving content must never yank them back down -- instead a
// small "jump to latest" affordance appears, and clicking it is the one thing that resumes
// following.
//
// WHY THIS FILE EXISTS SEPARATELY FROM `ui/Transcript.tsx`: this project has no DOM renderer at
// layer 1 (Global Constraint 13, `vitest.config.ts`'s `environment: "node"`), so the DECISION
// (should this arrival move the scroll position, should the "jump to latest" affordance show)
// lives here as total, pure functions `scrollFollow.test.ts` can exercise directly with no
// `HTMLElement` at all -- the same split `ui/heat.ts`/`ui/bench/selectors.ts` already use for a
// component whose real logic is plain data in, plain data out. `ui/Transcript.tsx`'s own effect
// stays thin: measure the DOM, call `followDecision`, act on the answer.
import { AUTO_SCROLL_NEAR_BOTTOM_PX } from "../constants";
import type { ChatItem } from "../runtime/store";

/** What the scroll container currently reports, refreshed on every `scroll` event (and after
 * every render that might have changed its content height) -- `ui/Transcript.tsx`'s own
 * `handleScroll`/layout effect are the two writers. Kept as two fields, not collapsed into a
 * single boolean, because they answer two different questions that happen to agree under the
 * simplest possible measurement strategy (distance from the bottom edge) but need not always:
 * `atBottom` is "is the container at/near its bottom edge RIGHT NOW"; `userScrolledUp` is "has
 * the reader, since the last time they were at the bottom, moved away from it" -- a persisted
 * fact a future measurement strategy (an `IntersectionObserver` on a bottom sentinel, say) could
 * update on a different cadence than `atBottom` itself. `followDecision` below takes both rather
 * than assuming they can never diverge. */
export interface FollowStatus {
  /** Whether the container's scroll position is within `AUTO_SCROLL_NEAR_BOTTOM_PX` of its own
   * bottom edge (`isNearBottom` below) -- or, before the container has ever been measured (no
   * scroll event has fired and no layout pass has run yet), the honest default `true`: a reader
   * who has never scrolled has never left the bottom, so "never scrolled" and "at the bottom"
   * start out the same fact (this module's own header doc, "or has never scrolled"). */
  readonly atBottom: boolean;
  /** Whether the reader has scrolled away from the bottom edge and not yet returned. Sticky in
   * the sense that it stays `true` across renders that do not themselves change the scroll
   * position (unlike `atBottom`, which is a fresh measurement every time) -- it is what keeps a
   * held-back transcript held back while several more items arrive in a row, not only the first
   * one after the reader scrolled up. */
  readonly userScrolledUp: boolean;
}

export interface FollowInput extends FollowStatus {
  /** Whether THIS decision is being asked because the transcript's own content changed since the
   * last one -- a new `ChatItem` appended, or an existing one's text/thinking grown by another
   * streaming delta (both are "content changed" from a reader's point of view: a growing
   * `streaming` row's live edge moves exactly like a new row arriving does). `false` for any
   * other reason a decision might be asked for (there is none today -- `ui/Transcript.tsx` only
   * ever calls `followDecision` from its items-keyed effect -- but the field is real input, not
   * decoration: nothing arrived is always `"hold"`, regardless of the other two facts, so a
   * future caller asking "should I follow" outside that effect gets the honest answer instead of
   * a scroll with nothing to justify it). */
  readonly newItemsArrived: boolean;
  /** Fix pass (observability.md §4.1, the view-switch defect): whether the transcript is the
   * VISIBLE one of the two mounted views right now. `ui/App.tsx` keeps both `Transcript` and
   * `TracePane` mounted across a view switch (toggling the `hidden` attribute, never remounting),
   * so this effect keeps firing on every arrival regardless of which tab is showing -- a hidden
   * transcript has `clientHeight: 0`, so measuring it and scrolling it would corrupt `atBottom`
   * with a reading that has nothing to do with where the reader actually left the scrollbar.
   * `false` is always `"hold"`, checked BEFORE `newItemsArrived` even, so a hidden transcript
   * neither scrolls nor (via `ui/Transcript.tsx` never calling `measureScroll` off the back of
   * it) flips `atBottomRef` while content keeps arriving underneath it. */
  readonly visible: boolean;
}

/** `followDecision`'s only two possible answers -- named as an action, not a boolean, so a
 * caller cannot mix up which way `true` points (`ui/Transcript.tsx`'s own effect switches on
 * this directly, no `if (result)` guesswork). */
export type FollowAction = "scroll_to_bottom" | "hold";

/** THE WHOLE DECISION, in one total function (mirrors `ui/heat.ts`'s `heatReading` in shape:
 * every fact the caller needs is a plain input, nothing is read from a DOM or a clock here).
 *
 * The rule, restated from this module's own header doc: nothing to react to is always `"hold"`
 * (no scroll happens for its own sake); otherwise `"scroll_to_bottom"` when the reader is at/near
 * the bottom already (covers "never scrolled" too, since `atBottom` defaults honestly to `true`
 * before any measurement -- see {@link FollowStatus.atBottom}'s own doc) OR has not scrolled up
 * and away; `"hold"` only in the remaining case, a reader who scrolled up and has not returned.
 *
 * `atBottom` is checked BEFORE `userScrolledUp`, not combined with `||` in one expression,
 * because it must win even over a STALE `userScrolledUp` flag: a reader who scrolls back down to
 * the bottom by hand is, at that instant, exactly as "following" as one who never left, and
 * `ui/Transcript.tsx`'s own `handleScroll` already clears `userScrolledUp` the moment `atBottom`
 * turns `true` again -- but this function does not trust the caller to have done that clearing
 * in the same tick a decision is asked for, so it re-derives the same precedence here rather
 * than assuming the two fields can never disagree. */
export function followDecision({ atBottom, userScrolledUp, newItemsArrived, visible }: FollowInput): FollowAction {
  if (!visible) {
    return "hold";
  }
  if (!newItemsArrived) {
    return "hold";
  }
  if (atBottom) {
    return "scroll_to_bottom";
  }
  return userScrolledUp ? "hold" : "scroll_to_bottom";
}

/** A comparable fingerprint of the transcript's own content -- item count plus a full
 * serialization of the LAST item (`""` when `items` is empty) -- that changes value exactly when
 * real content arrived: a new {@link ChatItem} appended (`items.length` changes), or the tail
 * item's own fields growing in place (a `streaming` row's `thinking`/`text` fed another delta, a
 * `tool` row's card resolving, a `user` row's echo confirming -- the JSON changes even though
 * `length` does not).
 *
 * WHY THIS EXISTS (defect fix, coordinator's in-product report: two full turns landed with the
 * transcript still scrolled to the top, `scrollTop: 0` against a `scrollHeight` 199px taller than
 * the viewport, on a reader who had never scrolled): `ui/Transcript.tsx`'s arrival effect used to
 * key off `items` itself, `useLayoutEffect(() => {...}, [items])`, on the assumption that a real
 * arrival gives it a new array reference. That assumption is false for THIS app's actual chat
 * projection -- `projection/chat.ts`'s `ChatLog.items()` returns `this.itemsArr` directly, and
 * every mutation (`push`, an index-assignment for in-place growth) mutates that SAME array in
 * place and never reassigns it; `runtime/reducer.ts`'s own comment on `AppState.chat` says as
 * much ("mutated in place... kept as a class instance... `appliedCount`'s own increment is what
 * tells `useSyncExternalStore` a new snapshot exists despite `chat`'s reference being
 * unchanged"). So `state.chat.items()` in `ui/App.tsx` hands `Transcript` the IDENTICAL array
 * object on every render, forever -- `items !== previousItems` is never true after the first
 * mount, so `[items]` as a dependency array fires exactly once (mount) and never again, no matter
 * how many turns complete. This function gives the effect a PRIMITIVE to depend on instead: two
 * renders whose signal strings are unequal are two renders where a reader would see something new
 * on screen, and `Object.is` on a string compares by VALUE, not by the mutated container's
 * identity -- which is what makes it survive `ChatLog`'s "same array, mutated forever" contract
 * where `items` itself cannot.
 *
 * Scoped to the LAST item deliberately, not the whole array (`scrollFollow.test.ts`'s own
 * dedicated coverage explains why this is enough): the reported defect and the streaming-delta
 * case this module's header doc already names are both "the live edge moved," and the live edge
 * is always the tail row. Full-array serialization on every render would cost O(transcript
 * length) per frame for no behavioral gain this bug, or the plan's own scope, asks for; a middle
 * row resolving in place (a tool call whose result arrived after later rows were already
 * appended) is a real but separate case, out of scope here exactly as `followDecision`'s own
 * `newItemsArrived` doc scopes "content changed" to the two arrivals this component's effect
 * actually asks about. */
export function transcriptContentSignal(items: readonly ChatItem[]): string {
  const last = items[items.length - 1];
  return `${items.length}:${last === undefined ? "" : JSON.stringify(last)}`;
}

/** Whether a scroll container's own reported distance from its bottom edge (`scrollHeight -
 * scrollTop - clientHeight`, `ui/Transcript.tsx`'s own `handleScroll`) still counts as "at the
 * bottom" for follow purposes. A container shorter than its own viewport (no scrollbar at all --
 * an empty or nearly-empty transcript) reports `0` here, which this correctly reads as `true`:
 * there is nothing below the fold to have scrolled away from. Negative input (defensive only;
 * a real `scrollHeight`/`scrollTop`/`clientHeight` triple cannot produce one) reads as `true` for
 * the identical reason `usable()` in `ui/heat.ts` refuses to draw a bar from a nonsense number --
 * "closer than zero" is still "at the bottom," not a distinct state to fabricate. */
export function isNearBottom(distanceFromBottomPx: number): boolean {
  return distanceFromBottomPx <= AUTO_SCROLL_NEAR_BOTTOM_PX;
}

/** Whether the "↓ latest" affordance (`data-jump-latest`, `ui/Transcript.tsx`) should be on
 * screen. `userScrolledUp && !atBottom`, not `!atBottom` alone: a fresh mount (session switch or
 * first load) starts `atBottom: true, userScrolledUp: false` (this module's own header doc, "On
 * session switch / first load, start at the bottom"), and a single stale, not-yet-recomputed
 * `atBottom` reading during that first layout pass must never flash the button before the reader
 * has done anything at all -- requiring `userScrolledUp` too means the button can only ever
 * appear after a REAL scroll-away has been observed, never from an initial-measurement race.
 * Disappears the instant `atBottom` turns `true` again (a manual scroll back down, or a click on
 * the button itself), which is the plan's own "disappears when at bottom." */
export function shouldShowJumpToLatest({ atBottom, userScrolledUp }: FollowStatus): boolean {
  return userScrolledUp && !atBottom;
}

/** A page covers several desktop viewports. Keep the first turn's
 * preamble with it. A pending echo doesn't start a new page. */
export function historyStart(items: readonly ChatItem[], pages: number): number {
  let remaining = pages * 16;
  let start = 0;
  for (let index = items.length - 1; index >= 0; index--) {
    const item = items[index];
    if (item?.kind !== "user" || item.turn === undefined) continue;
    if (remaining === 0) return start;
    start = index;
    remaining--;
  }
  return 0;
}
