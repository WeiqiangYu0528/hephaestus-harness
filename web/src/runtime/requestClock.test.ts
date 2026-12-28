import { afterEach, expect, it, vi } from "vitest";

import { elapsedRequestSeconds, subscribeToSeconds } from "./requestClock";

afterEach(() => { vi.useRealTimers(); });

it("advances during a silent request, catches up from wall time and stops on unsubscribe", () => {
  vi.useFakeTimers();
  vi.setSystemTime(100);
  const tick = vi.fn();
  const unsubscribe = subscribeToSeconds(tick);
  vi.advanceTimersByTime(12000);
  expect(tick).toHaveBeenCalledTimes(12);
  expect(elapsedRequestSeconds(100)).toBe(12);
  vi.setSystemTime(60100);
  expect(elapsedRequestSeconds(100)).toBe(60);
  expect(elapsedRequestSeconds(61000)).toBe(0);
  unsubscribe();
  vi.advanceTimersByTime(1000);
  expect(tick).toHaveBeenCalledTimes(12);
});
