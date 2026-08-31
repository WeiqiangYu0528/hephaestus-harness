// @ts-check
// The window (electron-shell-plan.md Task 3; electron-shell.md §1.1, §5.1, §5.2, §5.7).
// Exactly one `BrowserWindow`, the three unanimous-across-the-corpus `webPreferences` flags, no
// `preload` key at all, and `win.loadURL(url)` — nothing else. No `webRequest` handler, no
// `protocol.handle`, no `registerSchemesAsPrivileged`: all three are `scripts/check_boundaries.py`'s
// ELECTRON_FORBIDDEN identifiers (spec §1.1's custom-scheme route, refused), so an attempt to add
// one here fails the boundary check rather than merely review.
import { BrowserWindow } from "electron";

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
 * failure window").
 *
 * @param {string} url
 * @returns {import("electron").BrowserWindow}
 */
export function createWindow(url) {
  const win = new BrowserWindow({
    width: DEFAULT_WINDOW_WIDTH,
    height: DEFAULT_WINDOW_HEIGHT,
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

  win.loadURL(url);
  return win;
}
