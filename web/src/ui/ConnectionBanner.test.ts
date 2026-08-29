// `ConnectionBanner.tsx` is a thin render of `runtime/store`'s `bannerFor` selector -- it has
// no independently-testable logic of its own (the actual decision logic, and its tests, live in
// `runtime/reducer.test.ts`, right next to `bannerFor`). Rendering it to assert on the DOM would
// need jsdom, which Global Constraint 13 bans; that assertion is Task 8's Playwright suite,
// against `data-conn`/`role="status"` (spec §10.3 mechanism 3), not this layer.
//
// This file exists (every file this task creates gets a `*.test.ts` sibling) to pin the one
// thing checkable with no DOM: that the module exports exactly the component this task's file
// list promises, so a rename or a dropped export is caught here rather than only at Playwright
// time.
import { describe, expect, it } from "vitest";

import { ConnectionBanner } from "./ConnectionBanner";

describe("ConnectionBanner", () => {
  it("is exported as a function component", () => {
    expect(typeof ConnectionBanner).toBe("function");
  });
});
