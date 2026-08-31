// @ts-check
// Layer-1 tests for `navigation.js` (electron-shell-plan.md Task 3). Pure functions only — no
// Electron import, no window, no network. `wire` is exercised only by Task 5's Playwright test
// (this task's own text), so it has no test here.
import assert from "node:assert/strict";
import { test } from "node:test";

import { classifyNavigation, isOpenableExternally } from "../src/navigation.js";

const DAEMON_ORIGIN = "http://127.0.0.1:54321";

// ---------------------------------------------------------------------------------------
// classifyNavigation
// ---------------------------------------------------------------------------------------

test("classifyNavigation", async (t) => {
  await t.test("same origin, same path -> internal", () => {
    assert.equal(classifyNavigation(`${DAEMON_ORIGIN}/`, DAEMON_ORIGIN), "internal");
  });

  await t.test("same origin, different fragment -> internal (reload must work)", () => {
    // `window.location.reload()` navigates to the app's own URL, whose secret fragment the
    // page has already stripped (`web/src/runtime/secret.ts`'s `history.replaceState`) — a
    // same-origin URL carrying a DIFFERENT fragment from the one the window first loaded is
    // still the same window's own daemon, and blocking it would break reload entirely
    // (electron-shell.md §5.3, citing opencode's `src/main/windows.ts:263-268`).
    assert.equal(classifyNavigation(`${DAEMON_ORIGIN}/#k=${"a".repeat(64)}`, DAEMON_ORIGIN), "internal");
    assert.equal(classifyNavigation(`${DAEMON_ORIGIN}/#different-fragment`, DAEMON_ORIGIN), "internal");
    assert.equal(classifyNavigation(`${DAEMON_ORIGIN}/`, DAEMON_ORIGIN), "internal");
  });

  await t.test("same origin, different path -> internal", () => {
    assert.equal(classifyNavigation(`${DAEMON_ORIGIN}/some/path`, DAEMON_ORIGIN), "internal");
  });

  await t.test("same host, different port -> external (not this window's daemon)", () => {
    assert.equal(classifyNavigation("http://127.0.0.1:9999/", DAEMON_ORIGIN), "external");
  });

  await t.test("https://example.com -> external", () => {
    assert.equal(classifyNavigation("https://example.com/", DAEMON_ORIGIN), "external");
  });

  await t.test("file:///etc/passwd -> drop", () => {
    assert.equal(classifyNavigation("file:///etc/passwd", DAEMON_ORIGIN), "drop");
  });

  await t.test("a custom app scheme (hephaestus://x) -> drop", () => {
    assert.equal(classifyNavigation("hephaestus://x", DAEMON_ORIGIN), "drop");
  });

  await t.test("a malformed URL -> drop, not throw", () => {
    assert.doesNotThrow(() => {
      const result = classifyNavigation("not a url at all", DAEMON_ORIGIN);
      assert.equal(result, "drop");
    });
    assert.doesNotThrow(() => {
      assert.equal(classifyNavigation("", DAEMON_ORIGIN), "drop");
    });
    assert.doesNotThrow(() => {
      assert.equal(classifyNavigation("::::not-a-url::::", DAEMON_ORIGIN), "drop");
    });
  });
});

// ---------------------------------------------------------------------------------------
// isOpenableExternally -- the scheme guard's pure classifier, backing openExternal
// ---------------------------------------------------------------------------------------

test("isOpenableExternally", async (t) => {
  await t.test("http -> true", () => {
    assert.equal(isOpenableExternally("http://example.com/"), true);
  });

  await t.test("https -> true", () => {
    assert.equal(isOpenableExternally("https://example.com/path?q=1"), true);
  });

  await t.test("file -> false", () => {
    assert.equal(isOpenableExternally("file:///etc/passwd"), false);
  });

  await t.test("smb -> false", () => {
    assert.equal(isOpenableExternally("smb://server/share"), false);
  });

  await t.test("a custom/registered application scheme -> false", () => {
    assert.equal(isOpenableExternally("hephaestus://x"), false);
    assert.equal(isOpenableExternally("slack://open"), false);
  });

  await t.test("a malformed URL -> false, not throw", () => {
    assert.doesNotThrow(() => {
      assert.equal(isOpenableExternally("not a url at all"), false);
    });
    assert.doesNotThrow(() => {
      assert.equal(isOpenableExternally(""), false);
    });
  });
});
