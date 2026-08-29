import { describe, expect, it } from "vitest";

import { attemptsOf, bannerFor, initialState, update } from "./reducer";
import type { AppEvent } from "./reducer";

describe("update", () => {
  it("is pure: the same (state, event) applied twice yields deeply equal state and effect lists", () => {
    const state = initialState();
    const event: AppEvent = { type: "connection_status", status: { type: "connected" } };

    const [stateA, effectsA] = update(state, event);
    const [stateB, effectsB] = update(state, event);

    expect(stateA).toEqual(stateB);
    expect(effectsA).toEqual(effectsB);
    // And the input was never mutated -- a second call from the SAME starting state must see
    // the same starting state, not one the first call silently changed.
    expect(state).toEqual(initialState());
  });

  it("applies a connection_status event and counts it", () => {
    const [state] = update(initialState(), { type: "connection_status", status: { type: "connected" } });
    expect(state.connection).toEqual({ type: "connected" });
    expect(state.appliedCount).toBe(1);
  });

  it("applies a stream_delta event without touching connection state", () => {
    const [state] = update(initialState(), { type: "stream_delta" });
    expect(state.connection).toEqual({ type: "connecting" });
    expect(state.appliedCount).toBe(1);
  });

  it("retry_now while cannot_connect transitions to connecting and emits a reconnect effect", () => {
    const blocked = { connection: { type: "cannot_connect" as const, reason: "boom" }, appliedCount: 0 };
    const [state, effects] = update(blocked, { type: "retry_now" });
    expect(state.connection).toEqual({ type: "connecting" });
    expect(effects).toEqual([{ type: "reconnect" }]);
  });

  it("retry_now while not blocked is a no-op: no state change beyond the applied count, no effects", () => {
    const [state, effects] = update(initialState(), { type: "retry_now" });
    expect(state.connection).toEqual({ type: "connecting" });
    expect(effects).toEqual([]);
    expect(state.appliedCount).toBe(1);
  });

  it("no event is ever dropped: applying N events in sequence counts exactly N", () => {
    let state = initialState();
    const events: AppEvent[] = Array.from({ length: 37 }, () => ({ type: "stream_delta" }));
    for (const event of events) {
      [state] = update(state, event);
    }
    expect(state.appliedCount).toBe(37);
  });
});

describe("attemptsOf", () => {
  it("is zero outside `reconnecting`", () => {
    expect(attemptsOf({ type: "connecting" })).toBe(0);
    expect(attemptsOf({ type: "connected" })).toBe(0);
    expect(attemptsOf({ type: "offline" })).toBe(0);
    expect(attemptsOf({ type: "cannot_connect", reason: "x" })).toBe(0);
  });

  it("reports the real attempt count while reconnecting", () => {
    expect(attemptsOf({ type: "reconnecting", attempt: 3, retryInSeconds: 8 })).toBe(3);
  });
});

describe("bannerFor", () => {
  it("renders nothing for connecting and connected -- no banner for 'everything is fine'", () => {
    expect(bannerFor({ type: "connecting" })).toEqual({ sentence: null, showRetry: false });
    expect(bannerFor({ type: "connected" })).toEqual({ sentence: null, showRetry: false });
  });

  it("reconnecting names the countdown and offers Retry now", () => {
    const content = bannerFor({ type: "reconnecting", attempt: 2, retryInSeconds: 4 });
    expect(content.sentence).toContain("4s");
    expect(content.sentence).toContain("2");
    expect(content.showRetry).toBe(true);
  });

  it("offline shows no countdown, because no timer is running", () => {
    const content = bannerFor({ type: "offline" });
    expect(content.sentence).toBe("offline — waiting for the network");
    expect(content.sentence).not.toMatch(/\d/); // no digits anywhere -- no countdown to fake
    expect(content.showRetry).toBe(false);
  });

  it("cannot_connect names the typed reason and offers Retry now", () => {
    const content = bannerFor({ type: "cannot_connect", reason: "version mismatch: found 3, expected 9" });
    expect(content.sentence).toBe("cannot connect: version mismatch: found 3, expected 9");
    expect(content.showRetry).toBe(true);
  });

  it("all three failure states produce distinct sentences", () => {
    const sentences = [
      bannerFor({ type: "reconnecting", attempt: 1, retryInSeconds: 5 }).sentence,
      bannerFor({ type: "offline" }).sentence,
      bannerFor({ type: "cannot_connect", reason: "boom" }).sentence,
    ];
    expect(new Set(sentences).size).toBe(3);
  });
});
