// @ts-check
// Layer-1 tests for `chrome.js` (ui-mac-native-plan.md decision 4, Task 8). Pure -- no Electron,
// no window, no IO, matching every other pure/impure split in this codebase (`badge.test.js`,
// `failure.test.js`). `window.js`'s own use of `windowChromeOptions` -- the spread into
// `BrowserWindow`, the live `nativeTheme` "updated" subscription -- is exercised only by
// `npm --prefix electron run e2e` against a real window, not here, per this task's own brief.
import assert from "node:assert/strict";
import { test } from "node:test";

import { windowChromeOptions } from "../src/chrome.js";

test("windowChromeOptions", async (t) => {
  await t.test("darwin, light: hiddenInset chrome, light background", () => {
    assert.deepEqual(windowChromeOptions("darwin", false), {
      titleBarStyle: "hiddenInset",
      trafficLightPosition: { x: 16, y: 16 },
      titleBarOverlay: true,
      backgroundColor: "#FFFFFF",
    });
  });

  await t.test("darwin, dark: same chrome shape, dark background", () => {
    assert.deepEqual(windowChromeOptions("darwin", true), {
      titleBarStyle: "hiddenInset",
      trafficLightPosition: { x: 16, y: 16 },
      titleBarOverlay: true,
      backgroundColor: "#1C1C1E",
    });
  });

  await t.test("linux: only backgroundColor -- today's default frame is untouched", () => {
    assert.deepEqual(windowChromeOptions("linux", false), { backgroundColor: "#FFFFFF" });
  });

  await t.test("win32: only backgroundColor -- today's default frame is untouched", () => {
    assert.deepEqual(windowChromeOptions("win32", true), { backgroundColor: "#1C1C1E" });
  });

  await t.test(
    "no result, on any platform, ever carries frame/transparent/vibrancy (decision 4: no vibrancy)",
    () => {
      const results = [
        windowChromeOptions("darwin", false),
        windowChromeOptions("darwin", true),
        windowChromeOptions("linux", false),
        windowChromeOptions("win32", true),
      ];
      for (const result of results) {
        assert.ok(!("frame" in result), "must not set frame");
        assert.ok(!("transparent" in result), "must not set transparent");
        assert.ok(!("vibrancy" in result), "must not set vibrancy");
      }
    },
  );
});
