// @ts-check
// The window (electron-shell-plan.md Task 3; electron-shell.md §1.1, §5.1, §5.2, §5.7).
// Exactly one `BrowserWindow`, the three unanimous-across-the-corpus `webPreferences` flags, no
// `preload` key at all, and `win.loadURL(url)` — nothing else. No `webRequest` handler, no
// `protocol.handle`, no `registerSchemesAsPrivileged`: all three are `scripts/check_boundaries.py`'s
// ELECTRON_FORBIDDEN identifiers (spec §1.1's custom-scheme route, refused), so an attempt to add
// one here fails the boundary check rather than merely review.
//
// ui-mac-native-plan.md decision 4, Task 8 (electron-shell.md §5.2 amendment, 2026-10-01) adds the
// window's own chrome — `chrome.js`'s pure `windowChromeOptions`, spread into the constructor
// options below, plus a live `nativeTheme` subscription so the background stays correct if the OS
// theme changes after the window opens — and nothing else: still no preload, no IPC, no
// `insertCSS`, no `executeJavaScript`. The chrome is a property of the WINDOW, not a new channel to
// the page; see `chrome.js`'s own header for why that logic is a separate, independently-tested
// pure module rather than inlined here.
//
// 2026-10-04 (the in-window project switcher): `createWindow` takes optional `bounds`, which go into
// the same constructor options, so a switched-to window is created where the window it replaces is.
// Still a property of the WINDOW and nothing the page can see or reach.
import { BrowserWindow, nativeTheme } from "electron";

import { windowChromeOptions } from "./chrome.js";
import { DEFAULT_WINDOW_HEIGHT, DEFAULT_WINDOW_WIDTH } from "./constants.js";

/**
 * A NON-persistent session partition name (spec §5.7): a partition name with no leading
 * `persist:` prefix is Electron's own signal for an in-memory session, so this window writes no
 * cookies, no local storage, no IndexedDB and no HTTP cache to disk, and the session is
 * discarded when the window (and its process) goes away. Named, rather than left as Electron's
 * unnamed default in-memory session, only so a DevTools Application panel or a future log line
 * naming the partition is self-explanatory rather than blank.
 */
const SESSION_PARTITION = "hephaestus-shell";

/**
 * Creates the shell's one `BrowserWindow` (electron-shell.md §4.1: one window, one project) and
 * loads `url` into it — either the exact string `spawnGui` (`gui.js`) resolved with, or
 * `failureDocument`'s `data:` URL (Task 4) on a spawn failure. The same `webPreferences` apply to
 * both, per spec §4.5 and §5.1 ("all three, on every window the shell creates, including §4.5's
 * failure window"). Task 8 spreads `windowChromeOptions` in alongside them — the same call, for
 * every window this function creates, since there is only the one constructor call below.
 *
 * 2026-10-04: `bounds`, when given, replace the default size and position -- they go into the
 * constructor options, so the window is created where they say rather than at the default size and
 * moved afterwards (a window shown by the constructor would appear at the default size first, then
 * jump). A project switch passes the window it replaces, so the next project opens where the last
 * one was; startup and the About window pass nothing and get `DEFAULT_WINDOW_WIDTH` x
 * `DEFAULT_WINDOW_HEIGHT`, centred by Electron. Only the four numbers are read, and the spread sits
 * before `webPreferences`, so `bounds` has no way to touch the flags below.
 *
 * @param {string} url
 * @param {import("electron").Rectangle} [bounds]
 * @returns {import("electron").BrowserWindow}
 */
export function createWindow(url, bounds) {
  const win = new BrowserWindow({
    width: DEFAULT_WINDOW_WIDTH,
    height: DEFAULT_WINDOW_HEIGHT,
    ...windowChromeOptions(process.platform, nativeTheme.shouldUseDarkColors),
    ...(bounds === undefined ? {} : { x: bounds.x, y: bounds.y, width: bounds.width, height: bounds.height }),
    webPreferences: {
      // The three flags spec §5.1 calls "unanimous across the corpus" — there is no trade to
      // argue. With `sandbox: true` the renderer is an OS-sandboxed Chromium process with no
      // Node at all, which is what a page loaded from a network origin (the daemon's own, spec
      // §1.1) should be.
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
      partition: SESSION_PARTITION,
      // No `preload` key at all — spec §5.2, the decision this whole spec is actually about.
      // The renderer is a page on the daemon's own origin; everything it needs comes from the
      // daemon over the daemon's socket, so there is nothing for a preload/contextBridge API to
      // carry and no bridge to reach one through.
      //
      // `webSecurity` and `webviewTag` are deliberately left UNSET here, at their Electron
      // defaults (`true` and `false` respectively, spec §5.1) — turning `webSecurity` off is
      // how a custom-scheme shell makes cross-origin work, and §1.1 means this shell never
      // needs to; `webviewTag` would be a second, less-sandboxed content surface this shell has
      // no use for. Setting either explicitly here would invite a later "helpful" edit that
      // flips one; leaving them unset means there is no line to flip. (`webviewTag` and
      // `webSecurity: false` are both on `scripts/check_boundaries.py`'s ELECTRON_FORBIDDEN
      // list — this sentence names them only inside a comment, which the check strips before
      // scanning.)
    },
  });

  // Task 8: `windowChromeOptions` above set the window's INITIAL `backgroundColor`, read once at
  // construction. A live OS theme change needs a live `setBackgroundColor` call too, which is
  // what this subscription is for — reusing the exact same mapping
  // (`windowChromeOptions(...).backgroundColor`) rather than a second copy of the two hex
  // constants. `nativeTheme` is a SINGLETON (module-level in Electron's own main process), so the
  // listener is removed on `closed` — otherwise it would accumulate one per window for the life
  // of the process (every project switch, every About window).
  const onThemeUpdated = () => {
    win.setBackgroundColor(
      windowChromeOptions(process.platform, nativeTheme.shouldUseDarkColors).backgroundColor,
    );
  };
  nativeTheme.on("updated", onThemeUpdated);
  win.on("closed", () => {
    nativeTheme.removeListener("updated", onThemeUpdated);
  });

  win.loadURL(url);
  return win;
}
