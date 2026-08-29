// `useStore` is a one-line wrapper around React's own `useSyncExternalStore` -- calling a hook
// outside a component render throws ("Invalid hook call"), and rendering one for real needs a
// DOM, which Global Constraint 13 bans at this layer (the coordinator's Batch W3 addendum #7).
// There is no meaningful assertion this file can make beyond "the export exists and delegates
// to `store.subscribe`/`store.getSnapshot` by construction" -- which is exactly what reading
// `useStore.ts` itself already shows, so this test pins only the export's shape. Real coverage
// of the store actually driving a re-render is Task 8's Playwright suite.
import { describe, expect, it } from "vitest";

import { useStore } from "./useStore";

describe("useStore", () => {
  it("is exported as a function taking exactly one argument (the store)", () => {
    expect(typeof useStore).toBe("function");
    expect(useStore.length).toBe(1);
  });
});
