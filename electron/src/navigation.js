// @ts-check
// The navigation policy and the permission denial (electron-shell-plan.md Task 3;
// electron-shell.md §5.3, §5.4, §5.5). `classifyNavigation` and `isOpenableExternally` are pure
// — no Electron import at module scope, no window, testable with plain `node --test` (Task 3's
// own test list, and how `navigation.test.js` loads this file at all). `wire` is the impure half
// that installs the handlers onto a real `BrowserWindow`; it is exercised only by Task 5's
// Playwright test, per this task's own text.
//
// `electron`'s own `shell` export is deliberately NOT imported at the top of this file. A
// top-level `import { shell } from "electron"` is evaluated the instant anything imports this
// module — including `navigation.test.js`, which imports only the two pure functions below and
// runs under plain `node --test`, never inside a real Electron process. Outside Electron's own
// module loader, the `electron` package on disk is a small Node launcher whose default export is
// a path string, not `{ shell, app, BrowserWindow, ... }` — a static named import against it
// fails Node's own ESM export check before a single test runs. `getShell` below defers that
// resolution to `wire`'s call site, which real Electron is the only caller of.
import { createRequire } from "node:module";

import { parseProjectMenuRequest } from "./project.js";

/** @returns {Electron.Shell} */
function getShell() {
  const electronRequire = createRequire(import.meta.url);
  const electron = /** @type {typeof import("electron")} */ (electronRequire("electron"));
  return electron.shell;
}

/** @typedef {"internal" | "external" | "drop"} NavigationClass */

/**
 * Pure. `true` iff `url` is a scheme `shell.openExternal` may be handed (spec §5.3's scheme
 * guard): `http:` and `https:` only. Everything else — `file:`, `smb:`, any OS-registered
 * application scheme — is `false`, so a link the page renders (untrusted model output, spec
 * §5.3's own premise) can never reach the OS's own handler for it. A malformed `url` is `false`,
 * not a thrown error.
 *
 * @param {string} url
 * @returns {boolean}
 */
export function isOpenableExternally(url) {
  let parsed;
  try {
    parsed = new URL(url);
  } catch {
    return false;
  }
  return parsed.protocol === "http:" || parsed.protocol === "https:";
}

/**
 * Pure. Classifies a navigation target against the window's own daemon origin (spec §5.3):
 * `"internal"` when `url` shares `daemonOrigin` exactly (a same-origin URL carrying a different
 * path or fragment is still `"internal"` — `window.location.reload()` is a same-origin
 * navigation, and blocking it would break reload entirely, the case opencode's own comment
 * calls out at `src/main/windows.ts:263-268`); `"external"` for any other `http:`/`https:` URL,
 * because a different origin — even a different port on the same loopback host — is not this
 * window's daemon; `"drop"` for anything else, including a URL this function cannot parse at
 * all (never throws).
 *
 * @param {string} url
 * @param {string} daemonOrigin
 * @returns {NavigationClass}
 */
export function classifyNavigation(url, daemonOrigin) {
  let parsed;
  try {
    parsed = new URL(url);
  } catch {
    return "drop";
  }
  if (parsed.origin === daemonOrigin) {
    return "internal";
  }
  return isOpenableExternally(url) ? "external" : "drop";
}

/**
 * Logs that a navigation or `window.open` target was dropped rather than handed to the OS —
 * spec §5.3: "everything else … is dropped with a log line." Never logs the URL's fragment or
 * query string (Global Constraint 3): this module never touches the daemon's credential, but a
 * page could still render a link carrying an arbitrary fragment, and there is no reason to echo
 * one into a log.
 *
 * @param {string} label
 * @param {string} url
 */
function logDropped(label, url) {
  let originOnly = "<unparseable>";
  try {
    originOnly = new URL(url).origin;
  } catch {
    // Left as "<unparseable>" — the URL itself is not echoed.
  }
  console.error(`hephaestus: dropped ${label} to non-http(s) target (origin: ${originOnly})`);
}

/**
 * Installs the navigation policy and the permission denial onto `win` (spec §5.3, §5.4, §5.5).
 * Not exercised by this task's own tests — `wire` touches a real `BrowserWindow`, so it is
 * Task 5's Playwright job (this task's own text). Four things, each one ruling:
 *
 * 1. **Navigation** (spec §5.3): `setWindowOpenHandler` always denies the new-window action and
 *    hands an openable `http`/`https` target to `shell.openExternal` instead; `will-navigate`
 *    lets an internal navigation through unchanged (reload) and prevents everything else,
 *    routing an openable target the same way. One `window.open` target is recognised BEFORE
 *    that rule and answered locally: `hephaestus-app:project-menu?x=&y=`, the page's request for
 *    the native project menu (spec §5.2's amendment of 2026-10-04) -- see `options` below.
 * 2. **Permissions** (spec §5.4): `setPermissionRequestHandler` denies every request;
 *    `setPermissionCheckHandler` returns `false` for every check. v1 needs none.
 * 3. **DevTools** (spec §5.5): gated on `HEPH_ELECTRON_DEVTOOLS=1` in the shell's own
 *    environment. Rather than removing the default menu's "Toggle Developer Tools" item or its
 *    accelerator — which would mean a custom menu, ruled out by spec §7 — this closes DevTools
 *    the instant they open unless the gate is set, which catches every path to opening them
 *    (the menu item, the accelerator, a programmatic `openDevTools()` call) with one listener,
 *    so "the menu item and the accelerator follow the same gate" holds without a second menu.
 *
 * `options.onProjectMenu(point)` is called when the page asks for the project menu, with the
 * requested popup position in CSS pixels (`null` when the request carried none). The callback
 * receives nothing else, and the page receives nothing back -- the request is a `window.open`
 * the handler below always denies. It is optional: with no callback the request is still
 * recognised and swallowed, so it can never fall through to `openExternal` or a navigation.
 *
 * @param {import("electron").BrowserWindow} win
 * @param {string} daemonOrigin
 * @param {{ onProjectMenu?: (point: import("./project.js").ProjectMenuPoint | null) => void }} [options]
 * @returns {void}
 */
export function wire(win, daemonOrigin, options = {}) {
  const shell = getShell();

  win.webContents.setWindowOpenHandler(({ url }) => {
    // The project-menu request first. `hephaestus-app:` is not http(s), so even a request this
    // check somehow missed could only reach `logDropped` below -- never `openExternal`, never a
    // navigation. The callback is shielded so a throw inside it cannot turn this handler's
    // answer into anything but `deny`.
    const projectMenu = parseProjectMenuRequest(url);
    if (projectMenu !== null) {
      try {
        options.onProjectMenu?.(projectMenu.point);
      } catch (error) {
        console.error(
          `hephaestus: the project menu request failed: ${error instanceof Error ? error.message : String(error)}`,
        );
      }
      return { action: "deny" };
    }
    if (isOpenableExternally(url)) {
      shell.openExternal(url).catch(() => {
        // openExternal's own failure (no registered handler for the scheme, etc.) is the OS's
        // to report, not this shell's — there is nothing more useful to do with it here than
        // let the attempt silently not happen.
      });
    } else {
      logDropped("window.open", url);
    }
    // Always deny: this window's content lives at `daemonOrigin` alone (spec §1.1), so no
    // `window.open` may ever produce a second Electron window.
    return { action: "deny" };
  });

  win.webContents.on("will-navigate", (event, url) => {
    const classification = classifyNavigation(url, daemonOrigin);
    if (classification === "internal") {
      // Let it through unchanged — includes `window.location.reload()` (spec §4.4's own
      // ruling; this comment's citation lives on `classifyNavigation` above).
      return;
    }
    event.preventDefault();
    if (classification === "external") {
      shell.openExternal(url).catch(() => {});
    } else {
      logDropped("navigation", url);
    }
  });

  const session = win.webContents.session;
  session.setPermissionRequestHandler((_webContents, _permission, callback) => {
    callback(false);
  });
  session.setPermissionCheckHandler(() => false);

  win.webContents.on("devtools-opened", () => {
    if (process.env.HEPH_ELECTRON_DEVTOOLS !== "1") {
      win.webContents.closeDevTools();
    }
  });
}
