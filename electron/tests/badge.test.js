// @ts-check
// Layer-1 tests for `badge.js` (mac-app-plan.md Task 7). `applyBadgeState` only -- pure, no
// Electron import, no window, no network, matching every other pure/impure split in this
// codebase (`navigation.test.js`, `menu.test.js`). `pollLoop` is exercised only by Task 8's
// Playwright suite against a real `BrowserWindow`, not here.
import assert from "node:assert/strict";
import { test } from "node:test";

import { applyBadgeState } from "../src/badge.js";

/** @param {Partial<import("../src/badge.js").BadgeSnapshot>} [overrides]
 * @returns {import("../src/badge.js").BadgeSnapshot} */
function snapshot(overrides = {}) {
  return { approvalOpen: null, turnEndReason: null, connected: true, ...overrides };
}

test("applyBadgeState", async (t) => {
  // 1. approvalOpen null -> "true": badge becomes "1".
  await t.test('approvalOpen transitions null -> "true": badge becomes "1"', () => {
    const prev = snapshot({ approvalOpen: null });
    const next = snapshot({ approvalOpen: "true" });
    assert.equal(applyBadgeState(prev, next).badge, "1");
  });

  // 2. approvalOpen "true" -> null: badge clears (null).
  await t.test('approvalOpen transitions "true" -> null: badge clears', () => {
    const prev = snapshot({ approvalOpen: "true" });
    const next = snapshot({ approvalOpen: null });
    assert.equal(applyBadgeState(prev, next).badge, null);
  });

  // 3. turnEndReason null -> non-null: exactly one notify; the next poll with the SAME
  //    turnEndReason unchanged produces no second notify (de-dup on transition, not presence).
  await t.test('turnEndReason transitions null -> "completed": exactly one notify; unchanged next tick: no second notify', () => {
    const beforeEnd = snapshot({ turnEndReason: null });
    const justEnded = snapshot({ turnEndReason: "completed" });

    const first = applyBadgeState(beforeEnd, justEnded);
    assert.notEqual(first.notify, null);
    assert.equal(first.notify?.title, "Turn finished");

    // Same value held across a second tick (a stuck data-turn must not spam notifications).
    const second = applyBadgeState(justEnded, justEnded);
    assert.equal(second.notify, null);
  });

  // 4. connected: false on EITHER prev or next -> both badge and notify are null regardless of
  //    what the other fields say.
  await t.test("connected: false on prev or next suppresses both badge and notify", () => {
    const everythingElseFiring = snapshot({ approvalOpen: "true", turnEndReason: "completed" });

    const prevDisconnected = snapshot({ connected: false });
    const resultA = applyBadgeState(prevDisconnected, everythingElseFiring);
    assert.deepEqual(resultA, { badge: null, notify: null });

    const nextDisconnected = snapshot({ approvalOpen: "true", turnEndReason: "completed", connected: false });
    const resultB = applyBadgeState(snapshot(), nextDisconnected);
    assert.deepEqual(resultB, { badge: null, notify: null });
  });

  // 5. prev is null (first poll ever): treated as "everything was previously absent" -- a next
  //    with approvalOpen already "true" produces a badge but NOT a notification, even if
  //    turnEndReason is also already non-null on that very first poll (a notification is for a
  //    TRANSITION into "turn ended," which cannot have already happened before this app was
  //    watching).
  await t.test("prev is null (first poll ever): badge reflects next, but never a notify", () => {
    const next = snapshot({ approvalOpen: "true", turnEndReason: "completed" });
    const result = applyBadgeState(null, next);
    assert.equal(result.badge, "1");
    assert.equal(result.notify, null);
  });

  // A shape check alongside the five above: approvalOpen absent on both sides -> no badge, no
  // notify, nothing surprising.
  await t.test("steady state (nothing open, nothing just ended): no badge, no notify", () => {
    assert.deepEqual(applyBadgeState(snapshot(), snapshot()), { badge: null, notify: null });
  });

  await t.test('a pending approval at the moment a turn ends: notify title is "Approval needed"', () => {
    const prev = snapshot({ approvalOpen: null, turnEndReason: null });
    const next = snapshot({ approvalOpen: "true", turnEndReason: "needs_approval" });
    const result = applyBadgeState(prev, next);
    assert.equal(result.badge, "1");
    assert.equal(result.notify?.title, "Approval needed");
  });
});
