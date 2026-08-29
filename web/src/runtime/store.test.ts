import { describe, expect, it, vi } from "vitest";

import { createStore } from "./store";
import type { Event } from "../wire/generated/Event";
import type { SessionId } from "../wire/generated/SessionId";

/** A minimal, valid `stream_event` payload -- the store-level tests below only care that
 * DISPATCHING one is a real state application, never its content. */
function syntheticEvent(seq: number): Event {
  return {
    seq: seq as never,
    session: "s1" as SessionId,
    at: 0 as never,
    body: { journal: { type: "child_settled", child: "c1" as never, outcome: { outcome: "closed" } as never } },
  };
}

/** A manually-driven scheduler standing in for `requestAnimationFrame` (Global Constraint 13:
 * no jsdom, no real timers in a layer-1 test) -- captures every scheduled callback instead of
 * running it, so a test can assert "exactly one frame was scheduled" before choosing to flush
 * it. */
function fakeScheduler(): { schedule: (callback: () => void) => void; scheduledCount: number; flush: () => void } {
  const pending: (() => void)[] = [];
  return {
    schedule: (callback) => {
      pending.push(callback);
    },
    get scheduledCount() {
      return pending.length;
    },
    flush: () => {
      const callbacks = pending.splice(0, pending.length);
      for (const callback of callbacks) {
        callback();
      }
    },
  };
}

describe("createStore", () => {
  it("one hundred synthetic events applied in one frame produce one hundred state applications and exactly one notification", () => {
    const scheduler = fakeScheduler();
    const store = createStore(
      () => {},
      (cb) => {
        scheduler.schedule(cb);
      },
    );
    const listener = vi.fn();
    store.subscribe(listener);

    for (let i = 0; i < 100; i += 1) {
      store.dispatch({ type: "stream_event", event: syntheticEvent(i) });
    }

    // State was updated on every single dispatch -- the applied count equals the delivered
    // count (this task's test (3)), proven BEFORE the frame is even flushed.
    expect(store.getSnapshot().appliedCount).toBe(100);
    // But only ONE frame was scheduled for all 100 dispatches (this task's test (2)).
    expect(scheduler.scheduledCount).toBe(1);
    expect(listener).not.toHaveBeenCalled();

    scheduler.flush();
    expect(listener).toHaveBeenCalledTimes(1);
  });

  it("schedules a fresh notification after a prior one has been flushed", () => {
    const scheduler = fakeScheduler();
    const store = createStore(
      () => {},
      (cb) => {
        scheduler.schedule(cb);
      },
    );
    const listener = vi.fn();
    store.subscribe(listener);

    store.dispatch({ type: "stream_event", event: syntheticEvent(1) });
    scheduler.flush();
    expect(listener).toHaveBeenCalledTimes(1);

    store.dispatch({ type: "stream_event", event: syntheticEvent(1) });
    expect(scheduler.scheduledCount).toBe(1);
    scheduler.flush();
    expect(listener).toHaveBeenCalledTimes(2);
  });

  it("getSnapshot is referentially stable across a no-op notification tick", () => {
    const scheduler = fakeScheduler();
    const store = createStore(
      () => {},
      (cb) => {
        scheduler.schedule(cb);
      },
    );

    const before = store.getSnapshot();
    scheduler.flush(); // nothing was dispatched -- no frame was even scheduled
    const after = store.getSnapshot();
    expect(after).toBe(before);
  });

  it("runs effects immediately, not deferred to the notification frame", () => {
    const scheduler = fakeScheduler();
    const effects: string[] = [];
    const store = createStore(
      (effect) => effects.push(effect.type),
      (cb) => {
        scheduler.schedule(cb);
      },
    );

    store.dispatch({
      type: "connection_status",
      status: { type: "cannot_connect", reason: "boom" },
    });
    store.dispatch({ type: "retry_now" });

    expect(effects).toEqual(["reconnect"]); // ran before the frame was ever flushed
  });

  it("unsubscribe stops future notifications", () => {
    const scheduler = fakeScheduler();
    const store = createStore(
      () => {},
      (cb) => {
        scheduler.schedule(cb);
      },
    );
    const listener = vi.fn();
    const unsubscribe = store.subscribe(listener);
    unsubscribe();

    store.dispatch({ type: "stream_event", event: syntheticEvent(1) });
    scheduler.flush();

    expect(listener).not.toHaveBeenCalled();
  });
});
