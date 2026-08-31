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
import { app } from "electron";

import { failureDocument } from "./failure.js";
import { spawnGui } from "./gui.js";
import { wire } from "./navigation.js";
import { createWindow } from "./window.js";

// Lifecycle ruling 1 (electron-shell.md §4.2): quit when the last window closes, ON EVERY
// PLATFORM including macOS. The dock-survives-last-window convention exists so a dockless app
// can open a NEW window; this shell owns exactly one window for exactly one project (§4.1) and
// has no second window to open, so the convention's own reason does not apply here.
app.on("window-all-closed", () => app.quit());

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

async function main() {
  await app.whenReady();

  /** @type {string} */
  let url;
  try {
    url = await spawnGui({ cwd: process.cwd(), env: process.env });
  } catch (error) {
    const failure = /** @type {import("./gui.js").GuiSpawnFailure} */ (error);
    const win = openFailureWindow(failure);
    showCrashInstead(win);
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
}

main().catch((error) => {
  // A defect in the orchestration above itself, not a typed `GuiSpawnFailure` (caught inline
  // above) — there is no window to show it in, so this is the one place a bare `console.error`
  // is correct rather than a leak: `spawnGui`'s settled promise is the only thing in this module
  // that ever holds the credential, and it has already settled (resolved or rejected) by the
  // time this catch could run.
  console.error("hephaestus: fatal startup error:", error);
});
