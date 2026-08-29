// The two REAL browser-global wakeups (spec §4.4 R6): `online`/`offline` and
// `visibilitychange`. The third wakeup -- the user's explicit Retry click -- already has a
// wire: `ui/ConnectionBanner.tsx`'s button dispatches `retry_now` through `runtime/reducer.ts`,
// which `main.tsx` wires to `Supervisor.retryNow()` via `runtime/effects.ts`'s `EffectContext`.
// This module covers only the two this codebase had no existing path for.
//
// Kept deliberately dumb: `Supervisor.wake`/`Supervisor.goOffline` hold every actual decision
// (R5, R6, R8); this file is plumbing between DOM event targets and those two methods, which is
// also why it has no test of its own (Global Constraint 13: no jsdom -- there is nothing here
// to unit-test without one). `tests/e2e/connection.spec.ts`'s flow 9 is what actually exercises
// `online`/`offline` for real, via Playwright's `context.setOffline`.
export interface WakeupHandlers {
  onNetworkOnline(): void;
  onNetworkOffline(): void;
  onVisible(): void;
}

/** Wires `handlers` to `window`'s `online`/`offline` events and `document`'s
 * `visibilitychange`, returning a cleanup function that removes all three listeners. */
export function wireWakeups(handlers: WakeupHandlers): () => void {
  const onOnline = () => handlers.onNetworkOnline();
  const onOffline = () => handlers.onNetworkOffline();
  const onVisibilityChange = () => {
    if (document.visibilityState === "visible") {
      handlers.onVisible();
    }
  };

  window.addEventListener("online", onOnline);
  window.addEventListener("offline", onOffline);
  document.addEventListener("visibilitychange", onVisibilityChange);

  return () => {
    window.removeEventListener("online", onOnline);
    window.removeEventListener("offline", onOffline);
    document.removeEventListener("visibilitychange", onVisibilityChange);
  };
}
