// @ts-check
// The entry point (electron-shell-plan.md Task 4; electron-shell.md §4.1, §4.2, §4.3, §4.5).
// Deliberately short: await `app.whenReady()`, drive `spawnGui` (Task 2) for the daemon's URL,
// create the shell's one window (Task 3) and wire its navigation policy on success; on ANY
// typed failure from Task 2, the SAME window shape loads `failureDocument`'s (Task 4) inert
// `data:` URL instead (spec §4.5) — every one of `GuiSpawnFailure`'s kinds (`cwd-refused`,
// `binary-not-found`, `parse-failed`, `spawn-error`, `exited`, `timeout`) is handled the same
// way here, because `gui.js` already built a human-readable, credential-scrubbed `message` (and
// `stderrTail`) specific to each kind (spec §2.2's own four-row table) — there is nothing left
// for this module to branch on. This module runs inside real Electron (`electron .` loads it as
// `main`), so it imports `electron` directly, unlike `navigation.js`'s lazily-resolved `shell`.
//
// mac-app-plan.md Task 3 (coordinator amendment, 2026-09-03) adds the native menu here: install
// it once a window exists (success OR failure path -- `readMenuState` degrades gracefully to
// `{ sessionStatus: "none", approval: "none" }` when the page has neither attribute, which is
// exactly true of `failureDocument`'s own inert `data:` page), then refresh its `enabled` flags
// on a local poll tick. See `menu.js`'s own header for the two-channel mechanism this wiring
// drives (`fireSlash`/`fireClickHook`/`fireApprovalKey`) and `MENU_STATE_POLL_MS`'s own
// provenance comment for why the interval lives there and not in `constants.js`.
import { app, Menu } from "electron";

import { failureDocument } from "./failure.js";
import { spawnGui } from "./gui.js";
import { fireApprovalKey, fireClickHook, fireSlash, menuTemplate, MENU_STATE_POLL_MS, readMenuState } from "./menu.js";
import { wire } from "./navigation.js";
import { createWindow } from "./window.js";

/** Set by `installMenu` below; called from `window-all-closed` so the poll interval never
 * outlives its window. A plain module-level variable, not a class, because there is exactly one
 * window (§4.1) and therefore exactly one poll to ever stop — Task 3's own scope. */
let stopMenuPoll = () => {};

// Lifecycle ruling 1 (electron-shell.md §4.2): quit when the last window closes, ON EVERY
// PLATFORM including macOS. The dock-survives-last-window convention exists so a dockless app
// can open a NEW window; this shell owns exactly one window for exactly one project (§4.1) and
// has no second window to open, so the convention's own reason does not apply here.
app.on("window-all-closed", () => {
  stopMenuPoll();
  app.quit();
});

// Lifecycle ruling 2 (electron-shell.md §4.3): deliberately NO `app.requestSingleInstanceLock()`.
// The lock funnels a SECOND launch into the FIRST process, which is wrong here: a second launch
// of `electron .` is a second PROJECT (§4.1) and must get its own window and its own daemon, not
// be swallowed by the first. The lock becomes correct the same day this shell grows a deep-link
// entry point (a second `hephaestus://` launch would need funnelling into one process); it has
// none today, so it has no lock. There is no line of code for this ruling — the absence is the
// decision, and this comment is what makes it read as one.

// Lifecycle ruling 3 (electron-shell.md §4.2): NO daemon teardown on quit — no signal, no
// `kill`, no `stop`, on any path including quit. gateway-crate.md §6.6's idle shutdown (no
// admitted connection AND no running turn for `IDLE_SHUTDOWN`) owns the daemon's death, and its
// predicate is exactly what lets a turn started in a closing window finish after the window is
// gone. The daemon is not this process's child (spec §2.2) — this process never waits on it or
// signals it, on any path. There is no line of code for this ruling either.

/**
 * Lifecycle ruling 4 (electron-shell.md §4.5, §3.2's third bullet): no renderer auto-reload on
 * crash. A reload cannot succeed — the credential lived in one local variable in THIS process
 * for one navigation (spec §3.1) and was dropped the instant `loadURL` returned, so a reloaded
 * page has no secret and would only flicker through the "run hephaestus gui" screen with nothing
 * explaining why it is there. Show the crash instead, in the same window, via the same inert
 * failure document a spawn failure would use.
 *
 * @param {import("electron").BrowserWindow} win
 * @returns {void}
 */
function showCrashInstead(win) {
  win.webContents.on("render-process-gone", (_event, details) => {
    win.loadURL(
      failureDocument({
        title: "hephaestus's window crashed",
        message: `the renderer process is gone (reason: "${details.reason}")`,
        detail: "quit and relaunch — this window will not reload itself",
      }),
    );
  });
}

/**
 * spec §4.5: never a blank window — the same window shape as a live one, showing the child's own
 * message plus its captured (and already credential-scrubbed, `gui.js`'s own doing) stderr tail.
 *
 * @param {import("./gui.js").GuiSpawnFailure} failure
 * @returns {import("electron").BrowserWindow}
 */
function openFailureWindow(failure) {
  const url = failureDocument({
    title: "hephaestus gui failed",
    message: failure.message,
    detail: failure.stderrTail,
  });
  return createWindow(url);
}

/**
 * mac-app-plan.md Task 3: installs the native menu on `win` and starts the local poll that keeps
 * its `enabled` flags current. Installed on BOTH the success path and the failure-window path —
 * `readMenuState`'s own `?? "none"` defaults mean a failure document (which has neither
 * `[data-session-status]` nor `[data-approval]`) simply renders every gated item disabled, the
 * same honest state a fresh, sessionless window would show. Returns nothing; registers its own
 * `stopMenuPoll` so `window-all-closed` above can clear the interval.
 *
 * `onAbout` opens a SECOND, tiny, inert window via the SAME `createWindow`/`failureDocument`
 * pair the failure path already uses — not a `win.loadURL` on the live window, which would
 * navigate away from (and drop) whatever session is on screen. This is a deliberate reading of
 * electron-shell.md §4.1's "one window, one project": that ruling is about one window PER
 * DAEMON/PROJECT, not a blanket ban on any auxiliary native window, and an inert About panel
 * carries no project of its own to be a second one of. Flagged here for the coordinator's review
 * rather than assumed uncontroversial, since the amendment's own brief did not specify About's
 * exact mechanism.
 *
 * @param {import("electron").BrowserWindow} win
 * @returns {void}
 */
function installMenu(win) {
  /** @type {import("./menu.js").MenuActions} */
  const actions = {
    onAbout: () => {
      createWindow(
        failureDocument({
          title: "Hephaestus",
          message: "an event-sourced coding-agent harness (pre-1.0)",
          detail: "Session and Help menu items need an active session; Approve items need a pending approval.",
        }),
      );
    },
    // File > Open Project… stays permanently `enabled: false` in this build (menu.js's own
    // comment on that item) — mac-app-plan.md Task 6 wires a real picker and a real callback
    // here; this one is unreachable until then.
    onOpenProject: () => {},
    onSlash: (verb) => {
      fireSlash(win, verb).catch(() => {
        // The page's own affair to have failed silently at (no focusable composer right now) —
        // mirrors `navigation.js`'s own `openExternal(url).catch(() => {})`.
      });
    },
    onClickHook: (selector) => {
      fireClickHook(win, selector).catch(() => {});
    },
    onApprovalKey: (key) => {
      fireApprovalKey(win, key);
    },
  };

  /** @param {import("./menu.js").MenuState} state */
  function rebuild(state) {
    Menu.setApplicationMenu(Menu.buildFromTemplate(menuTemplate(state, actions)));
  }

  // Installed once, synchronously, with the honest "nothing is ready yet" state — the first
  // poll tick (below) refreshes it against whatever the page actually renders.
  rebuild({ sessionStatus: "none", approval: "none" });

  const interval = setInterval(() => {
    readMenuState(win)
      .then((state) => rebuild(state))
      .catch(() => {
        // A page mid-navigation (e.g. loading the failure document) can transiently reject an
        // `executeJavaScript` call — leave the menu exactly as it was; the next tick recovers.
      });
  }, MENU_STATE_POLL_MS);

  stopMenuPoll = () => clearInterval(interval);
}

async function main() {
  await app.whenReady();

  /** @type {string} */
  let url;
  try {
    // mac-app.md §5.1: the packaging object is plain data — `resolveBinary`'s (via `gui.js`'s
    // `spawnGui`) new third rung, tried between `$HEPHAESTUS_BIN` and `$PATH`. `gui.js` imports
    // no Electron module; `app.isPackaged`/`process.resourcesPath` are read here, in `main.js`,
    // and passed down the same way `env` already is.
    const packaging = { isPackaged: app.isPackaged, resourcesPath: process.resourcesPath };
    url = await spawnGui({ cwd: process.cwd(), env: process.env, packaging });
  } catch (error) {
    const failure = /** @type {import("./gui.js").GuiSpawnFailure} */ (error);
    const win = openFailureWindow(failure);
    showCrashInstead(win);
    installMenu(win);
    return;
  }

  // Global Constraint 3: never log `url` itself — only the cwd and the origin, matching spec
  // §3.2's own rule ("The shell logs 'started a daemon for <cwd>' and the origin, never the
  // fragment"). `new URL(url).origin` carries no credential; the fragment is not part of `origin`.
  const origin = new URL(url).origin;
  console.log(`hephaestus: started a daemon for ${process.cwd()}`);
  console.log(`hephaestus: origin ${origin}`);

  const win = createWindow(url);
  wire(win, origin);
  showCrashInstead(win);
  installMenu(win);
}

main().catch((error) => {
  // A defect in the orchestration above itself, not a typed `GuiSpawnFailure` (caught inline
  // above) — there is no window to show it in, so this is the one place a bare `console.error`
  // is correct rather than a leak: `spawnGui`'s settled promise is the only thing in this module
  // that ever holds the credential, and it has already settled (resolved or rejected) by the
  // time this catch could run.
  console.error("hephaestus: fatal startup error:", error);
});
