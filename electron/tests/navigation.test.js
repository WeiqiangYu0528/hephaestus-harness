// @ts-check
// Layer-1 tests for `navigation.js` (electron-shell-plan.md Task 3). Pure functions only — no
// Electron import, no window, no network. `wire` is exercised only by Task 5's Playwright test
// (this task's own text), so it has no test here.
import assert from "node:assert/strict";
import { test } from "node:test";

import { classifyNavigation, isOpenableExternally } from "../src/navigation.js";
import { parseProjectMenuRequest } from "../src/project.js";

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

// ---------------------------------------------------------------------------------------
// The project-menu request (2026-10-04) -- what `wire`'s `setWindowOpenHandler` classifies on.
// `wire` itself is exercised only against real Electron (it takes a real `BrowserWindow`); what
// keeps a missed intercept harmless is pure, so it is pinned here.
// ---------------------------------------------------------------------------------------

test("the project-menu request (hephaestus-app:project-menu)", async (t) => {
  const REQUEST = "hephaestus-app:project-menu?x=1&y=2";

  await t.test("is not openable externally: a missed intercept can never reach shell.openExternal", () => {
    assert.equal(isOpenableExternally(REQUEST), false);
    assert.equal(isOpenableExternally("hephaestus-app:project-menu"), false);
    assert.equal(isOpenableExternally("hephaestus-app:project-menu?x=-1&y=abc"), false);
  });

  await t.test("is not a navigation either: will-navigate prevents it and drops it", () => {
    assert.equal(classifyNavigation(REQUEST, DAEMON_ORIGIN), "drop");
    assert.equal(classifyNavigation("hephaestus-app:project-menu", DAEMON_ORIGIN), "drop");
  });

  await t.test("is recognised by the parser `wire` asks first, with its point", () => {
    assert.deepEqual(parseProjectMenuRequest(REQUEST), { point: { x: 1, y: 2 } });
  });

  await t.test("no URL that is openable externally is ever taken for the request", () => {
    // The handler asks the parser BEFORE its http(s)-or-drop rule, so the two must partition:
    // an ordinary link can never be swallowed as a menu request, and the request can never be
    // handed to the OS. A path that merely says `project-menu` on an http(s) URL is still a link.
    const urls = [
      "http://example.com/",
      "https://example.com/project-menu?x=1&y=2",
      "http://127.0.0.1:54321/project-menu?x=1&y=2",
      "https://example.com/?x=1&y=2#project-menu",
    ];
    for (const url of urls) {
      assert.equal(isOpenableExternally(url), true, url);
      assert.equal(parseProjectMenuRequest(url), null, url);
    }
    for (const url of [REQUEST, "hephaestus-app:project-menu", "hephaestus-app:project-menu?x=1"]) {
      assert.notEqual(parseProjectMenuRequest(url), null, url);
      assert.equal(isOpenableExternally(url), false, url);
    }
  });
});
