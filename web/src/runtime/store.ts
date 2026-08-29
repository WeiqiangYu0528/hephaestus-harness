// The seam Global Constraint 14's `ui/` row names: "runtime/'s the store's read+dispatch API,"
// the ONLY module under `runtime/` that `ui/` may import (`scripts/check_boundaries.py`'s
// `UI_RUNTIME_ALLOWED_MODULES`). Everything a component needs -- `AppState`, `AppEvent`, the
// `Store` interface, and `createStore` itself -- is exported or re-exported from here so `ui/`
// never has to reach into `reducer.ts`/`effects.ts`/`connection.ts` directly.
//
// The coalescing ruling, spec §5.1, is implemented here and nowhere else: `dispatch` applies
// `update` -- and therefore mutates `state`/`snapshot` -- on EVERY call, immediately; the
// subscriber notification is what gets coalesced to at most one per animation frame. Dropping a
// notification is a repaint nobody needed; dropping an event would be a hole in the log's
// projection (spec §4.6's idempotence claim), which is why only the former ever happens.
import { initialState, update } from "./reducer";
import type { AppEvent, AppState, Effect } from "./reducer";

export type { AppEvent, AppState, BannerContent, ConnectionStatus, EntryNotice, EntryState, TurnState } from "./reducer";
export {
  attemptsOf,
  bannerFor,
  echoAttribute,
  initialState,
  noComposerNoticeFor,
  turnExecutionServed,
} from "./reducer";
export type { ChatImage, ChatItem, EchoState, ToolCard, ToolCardState } from "../projection/chat";
export { entryNoticeFor } from "./entry";
// `ui/` may reach `projection/` for TYPES only (Global Constraint 14's `ui/` row) -- `renderAnsi`
// is a VALUE, so it is re-exported here, through the one module `ui/` may import values from
// (`UI_RUNTIME_ALLOWED_MODULES`), exactly like every other pure selector on this page.
export type { AnsiLine, AnsiSegment } from "../projection/ansi";
export { CURSOR_CONTROL_NOTICE, renderAnsi } from "../projection/ansi";

export interface Store {
  /** Referentially stable across a no-op notification tick: `useSyncExternalStore`'s
   * `getSnapshot` contract requires this so React does not loop (this task's test (5)). Only
   * reassigned inside `dispatch`, when `update` actually runs. */
  getSnapshot(): AppState;
  subscribe(listener: () => void): () => void;
  dispatch(event: AppEvent): void;
}

/** The default schedule: one subscriber wake-up per animation frame (spec §5.1). Injectable so
 * `store.test.ts` can drive the coalescing rule deterministically with a stubbed
 * `requestAnimationFrame`, per this batch's own no-jsdom, no-real-timers testing rule. */
function scheduleOncePerFrame(callback: () => void): void {
  requestAnimationFrame(() => callback());
}

export function createStore(
  onEffect: (effect: Effect) => void,
  scheduleNotify: (callback: () => void) => void = scheduleOncePerFrame,
): Store {
  let state = initialState();
  const listeners = new Set<() => void>();
  let notifyScheduled = false;

  function dispatch(event: AppEvent): void {
    const [nextState, effects] = update(state, event);
    // Applied immediately, every time -- this is the half of spec §5.1's rule that is NEVER
    // coalesced. `effects` run immediately too: an effect this batch's own reconnect button
    // fires must not wait a frame to happen.
    state = nextState;
    for (const effect of effects) {
      onEffect(effect);
    }

    if (notifyScheduled) {
      return;
    }
    notifyScheduled = true;
    scheduleNotify(() => {
      notifyScheduled = false;
      for (const listener of listeners) {
        listener();
      }
    });
  }

  return {
    getSnapshot: () => state,
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    dispatch,
  };
}
