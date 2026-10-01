// @ts-check
// The window's chrome (ui-mac-native-plan.md decision 4, Task 8; electron-shell.md §5.2
// amendment, mac-app.md §3.4 note). Pure: no Electron import, no window, no IO —
// `windowChromeOptions` only computes the `BrowserWindow` constructor options `window.js` spreads
// in, the same pure/impure split every other file in this directory already keeps
// (`badge.js`'s `applyBadgeState`, `failure.js`'s `failureDocument`, `menu.js`'s `readMenuState`).
//
// macOS gets a hidden-but-inset title bar: the native traffic lights float inside the window's
// own content instead of a native bar pushing the page down, which is what lets the page's
// light-grey sidebar (decision 4) draw underneath them. Electron exposes this as three
// constructor options used together — `titleBarStyle: "hiddenInset"` keeps the traffic lights
// drawn and inset; `trafficLightPosition` places them; `titleBarOverlay: true` is what makes
// Electron 42 additionally publish the Window Controls Overlay CSS environment variables
// (`env(titlebar-area-x)` and friends) on macOS, which is how the PAGE learns where the gap is —
// without the main process ever telling the page it is running inside Electron at all
// (electron-shell.md §5.2's amendment). Every other platform keeps today's default frame
// unchanged: mac is the only packaged target (mac-app.md §1.1), so there is no peer figure to
// provenance for a non-mac frame yet, and this function has nothing to add there beyond the
// flash-avoiding background color below.
//
// No vibrancy, no `transparent`, no `frame: false`: decision 4 is an inset traffic light, not a
// translucent window, and this file's own tests (`chrome.test.js`) pin the absence.
//
// The figures themselves (the traffic-light position and the two background colors) live in
// `constants.js`, each with its provenance comment.
import { TRAFFIC_LIGHT_POSITION, WINDOW_BACKGROUND_DARK, WINDOW_BACKGROUND_LIGHT } from "./constants.js";

/**
 * @typedef {{
 *   titleBarStyle: "hiddenInset",
 *   trafficLightPosition: { x: number, y: number },
 *   titleBarOverlay: true,
 *   backgroundColor: string,
 * }} DarwinWindowChrome
 */

/**
 * @typedef {{ backgroundColor: string }} DefaultWindowChrome
 */

/**
 * The `BrowserWindow`'s own initial background color — read once at construction, before any
 * page exists, so it is what paints for the one frame between the window appearing and the page's
 * first paint. The two values, and what they must match, are `constants.js`'s
 * `WINDOW_BACKGROUND_LIGHT` / `WINDOW_BACKGROUND_DARK`.
 *
 * @param {boolean} shouldUseDarkColors
 * @returns {string}
 */
function backgroundColorFor(shouldUseDarkColors) {
  return shouldUseDarkColors ? WINDOW_BACKGROUND_DARK : WINDOW_BACKGROUND_LIGHT;
}

/**
 * The `BrowserWindow` constructor options electron-shell.md §5.2's amendment covers: on macOS, a
 * hidden-but-inset title bar whose traffic lights sit inside the page's own sidebar (decision 4);
 * everywhere else, just the flash-avoiding background color, leaving today's default frame
 * untouched.
 *
 * Pure function of its two inputs — no Electron import, so `window.js` (not this module) reads
 * `process.platform` and `nativeTheme.shouldUseDarkColors` and passes them in. The same seam
 * `badge.js`'s `applyBadgeState` and `menu.js`'s `readMenuState` already use to keep
 * Electron-state-reading out of the function under test, so this file's own tests
 * (`chrome.test.js`) call it directly with no Electron process to construct.
 *
 * @param {NodeJS.Platform} platform
 * @param {boolean} shouldUseDarkColors
 * @returns {DarwinWindowChrome | DefaultWindowChrome}
 */
export function windowChromeOptions(platform, shouldUseDarkColors) {
  const backgroundColor = backgroundColorFor(shouldUseDarkColors);

  if (platform === "darwin") {
    return {
      titleBarStyle: "hiddenInset",
      // Spread into a fresh object per call -- `window.js` may call this more than once (an About
      // window, a switched project's new window, Task 8's own `nativeTheme` "updated" re-read) and
      // nothing here should hand two windows a reference to the SAME point object.
      trafficLightPosition: { ...TRAFFIC_LIGHT_POSITION },
      titleBarOverlay: true,
      backgroundColor,
    };
  }

  return { backgroundColor };
}
