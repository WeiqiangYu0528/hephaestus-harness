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
// on a poll tick. See `menu.js`'s own header for the two-channel mechanism this wiring drives
// (`fireSlash`/`fireClickHook`).
//
// mac-app-plan.md Task 7 (mac-app.md §4, 2026-09-04) adds the dock badge and macOS
// notifications, and — per the coordinator's brief ("there must be exactly one setInterval in
// the app") — is also where the menu's OWN separate poll timer was retired: `startLiveWindowPolling`
// below now drives BOTH `readMenuState` (Task 3's job) and `applyBadgeState` (Task 7's job) off
// `badge.js`'s single `pollLoop`, one `setInterval`, one window. See that function's own doc for
// the running->idle derivation `pollLoop` itself does not do (it only relays the raw poll each
// tick, per its own header comment) and `applyBadgeAction`'s doc for the macOS-only guard
// (Constraint 7a).
//
// mac-app-plan.md Task 6 (mac-app.md §5.4) replaces this module's original one-shot `main()`
// with a launch sequence (`runLaunchSequence`, below): three rungs, run once at startup — the
// existing cwd, the most recent project, the native picker. See that function's own doc.
//
// 2026-10-04 (the in-window project switcher: mac-app.md §5.4, and electron-shell.md §5.2's
// amendment of the same date) replaces what Task 6 built for SWITCHING. Task 6 closed the window
// first and ran the launch sequence again, so a canceled picker left no window at all and quit
// the app. Now `openFromPicker` asks for a folder while the current window stays open, and
// `switchTo` starts the new project's daemon (`spawnProject`) BEFORE it touches that window. Only
// then does it show the new window (`showProjectWindow`) at the old window's bounds and close the
// old one. A canceled picker or a failed start changes nothing but an alert. And because the new
// window exists before the old one closes, the window count never reaches zero, so
// electron-shell.md §4.2's "quit when the last window closes" has nothing to misfire on.
// `showProjectMenu` is the other half of the feature: the one native popup the page may ask for.
//
// Two smaller additions since. A recent project whose folder has been deleted since it was recorded
// never reaches `spawnProject`: `switchTo` says so in an alert and drops the entry from the recents
// file. And `HEPH_ELECTRON_USER_DATA` (read at the top of `main()`, parsed by `project.js`'s
// `userDataOverride`) moves Electron's `userData` directory -- where that file lives -- so tests
// and dev runs can use a scratch one instead of the real profile.
//
// 2026-10-05 (mac-app.md §5.1's ruling of that date): an app started from Finder or the Dock has
// launchd's bare `PATH`, and the daemon -- so the agent's bash tool, its hooks and its stdio MCP
// servers -- inherits it. `daemonEnv` (below) asks the user's login shell for its `PATH` once, before
// the first `spawnGui`, and hands `spawnGui` the environment with that one variable replaced. Any
// failure keeps the launch `PATH` and logs one line. Only a packaged app does this: the dev shell is
// started from a terminal and keeps the `PATH` it has.
import { existsSync, mkdirSync, realpathSync } from "node:fs";
import { homedir, totalmem } from "node:os";
import { basename, resolve as resolvePath } from "node:path";

import { app, dialog, Menu, Notification } from "electron";

import { openCheckWindow } from "./localCheck.js";
import { applyBadgeState, BADGE_POLL_INTERVAL_MS, pollLoop } from "./badge.js";
import { failureDocument } from "./failure.js";
import { spawnGui } from "./gui.js";
import { fireClickHook, fireSlash, menuTemplate, readMenuState, recentProjectItems } from "./menu.js";
import { wire } from "./navigation.js";
import {
  addRecentProject,
  chooseProjectDirectory,
  loadRecents,
  projectMenuEntries,
  removeRecentProject,
  saveRecents,
  userDataOverride,
  withProjectMenuFlag,
} from "./project.js";
import { LOGIN_SHELL_PATH_TIMEOUT_MS, osUserShell, resolveLoginShellPath, runCommand } from "./shellPath.js";
import { createWindow } from "./window.js";

/** Set by `startLiveWindowPolling` below; called from `window-all-closed` so the ONE poll
 * interval never outlives its window, and by `startLiveWindowPolling` itself before it starts the
 * next window's (a project switch). A plain module-level variable, not a class, because there
 * is exactly one window (§4.1) and therefore exactly one poll to ever stop. Renamed from Task
 * 3's original `stopMenuPoll` — the same timer now stops both the menu refresh and the badge
 * poll, so a name naming only the menu half would be stale. */
let stopPoll = () => {};

/** The shell's one window (§4.1), tracked here (not just a local in `main()`) so `switchTo` can
 * read its bounds and close it once the next project's window is up. `null` before the first
 * window opens. Set only by `setCurrentWindow`, together with `currentCwd`. */
/** @type {import("electron").BrowserWindow | null} */
let currentWindow = null;

/** The realpath'd directory of the project `currentWindow` shows (2026-10-04); `null` while that
 * window shows no project — a failure window — and before any window. `switchTo` compares what the
 * human picks against it (choosing the project that is already open just focuses its window), and
 * both project menus show it as the checked row. */
/** @type {string | null} */
let currentCwd = null;

/** File > Open Recent's rows (2026-10-04): `projectMenuEntries`' output, cached here and
 * refreshed by `refreshRecentMenuEntries` — after each project opens, and when `switchTo` drops a
 * folder that has vanished — rather than recomputed on every poll tick, which would read the recents
 * file and stat up to ten folders every 1.5 s for a list that only changes at those two moments. The
 * in-window popup does NOT use this cache: it is built fresh each time it is asked for. */
/** @type {import("./project.js").ProjectMenuEntry[]} */
let recentMenuEntries = [];

/** True from the moment `switchTo` starts until it has swapped in the new window, or failed. A
 * second request in that time — a double click, ⌘O pressed twice — is a no-op rather than a
 * second daemon start racing the first. */
let switchingProject = false;

/** True while the folder picker is on screen, so asking for it again does not stack a second one. */
let pickerOpen = false;

/** True while the native project popup is on screen. Cleared by the popup's own close callback. */
let projectMenuOpen = false;

/** The login shell's `PATH` lookup (`daemonEnv`), started by the first project that needs it and
 * shared by every later one -- the shell runs once per launch, not once per project. `null` until
 * then. Holds a promise because that first caller is still waiting on the shell. */
/** @type {Promise<string | null> | null} */
let loginShellPath = null;

// Lifecycle ruling 1 (electron-shell.md §4.2): quit when the last window closes, ON EVERY
// PLATFORM including macOS. The dock-survives-last-window convention exists so a dockless app
// can open a NEW window; this shell owns exactly one window for exactly one project (§4.1) and
// has no second window to open, so the convention's own reason does not apply here.
app.on("window-all-closed", () => {
  stopPoll();
  // mac-app.md §4.2: "a badge that goes stale silently is worse than one that says nothing" —
  // the same reasoning extends to a window that is simply GONE. Without this, a badge left at
  // "1" by the closing window's last poll tick would sit there, now describing nothing, until
  // either the next window's first poll happens to also read "1" (coincidence, not correctness)
  // or the whole app quits. Explicit, unconditional clear — cheap, and macOS-guarded like every
  // other call into `app.dock`/`Notification` (Constraint 7a).
  applyBadgeAction(null, null);
  // A project switch never gets here: `switchTo` opens the new window BEFORE it closes the old
  // one, so the count goes from two to one, never to zero. (Until 2026-10-04 a `switchingProject`
  // check stood here to suppress this quit across the close-then-reopen gap. That gap is gone,
  // and so is the check — keeping it would have left the app alive with no window if the human
  // closed the window while a switch was still starting its daemon.)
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
 * Rebuilds `recentMenuEntries` from the recents file and `currentCwd` (the current project is the
 * checked row, so the rows depend on both). The one place `recentMenuEntries` is written. Called when
 * a project opens (`setCurrentWindow`) and when `switchTo` drops a vanished folder from the file: the
 * two moments the list changes.
 *
 * @returns {void}
 */
function refreshRecentMenuEntries() {
  recentMenuEntries = projectMenuEntries(loadRecents(app.getPath("userData")), currentCwd, existsSync, homedir());
}

/**
 * Records which window is the shell's one window and which project it shows (`null` for a window
 * that shows none, i.e. a failure window), then refreshes File > Open Recent's cached rows against
 * both. The one place `currentWindow` and `currentCwd` are written, and it refreshes the rows in the
 * same breath, so the three cannot disagree.
 *
 * @param {import("electron").BrowserWindow} win
 * @param {string | null} cwd the project's realpath'd directory
 * @returns {void}
 */
function setCurrentWindow(win, cwd) {
  currentWindow = win;
  currentCwd = cwd;
  refreshRecentMenuEntries();
}

/**
 * spec §4.5: never a blank window — the same window shape as a live one, showing the child's own
 * message plus its captured (and already credential-scrubbed, `gui.js`'s own doing) stderr tail.
 * Startup only: a project SWITCH that fails keeps the window it has and shows an alert instead
 * (`switchTo`).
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
  const win = createWindow(url);
  setCurrentWindow(win, null);
  return win;
}

/**
 * mac-app-plan.md Task 3: installs the native menu on `win`, with the honest "nothing is ready
 * yet" state. Installed on BOTH the success path and the failure-window path — `readMenuState`'s
 * own `?? "none"` defaults mean a failure document (which has neither `[data-session-status]`
 * nor `[data-approval]`) simply renders every gated item disabled, the same honest state a
 * fresh, sessionless window would show.
 *
 * mac-app-plan.md Task 7 (2026-09-04): this function no longer starts its own poll timer — it
 * returns `rebuild` instead, so `startLiveWindowPolling` (below) can drive it from `badge.js`'s
 * single `pollLoop` tick. `installMenuAndPoll` is the pair's usual caller.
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
 * 2026-10-04: File > Open Recent's rows are not part of the `state` `rebuild` is called with —
 * `rebuild` adds them itself, from `recentMenuEntries`, so the poll tick (which knows only what the
 * page renders) never has to carry them.
 *
 * @param {import("electron").BrowserWindow} win
 * @returns {(state: import("./menu.js").MenuState) => void} `rebuild` — call it with a fresh
 *   `MenuState` to refresh the installed menu's `enabled` flags.
 */
function installMenu(win) {
  /** @type {import("./menu.js").MenuActions} */
  const actions = {
    onCheckPage: () => {
      if (!win.isDestroyed()) openCheckWindow(win).catch(() => dialog.showErrorBox("Page check", "Could not open the check window."));
    },
    onAbout: () => {
      createWindow(
        failureDocument({
          title: "Hephaestus",
          message: "an event-sourced coding-agent harness (pre-1.0)",
          detail: "Session and Help menu items need an active session; Approve items need a pending approval.",
        }),
      );
    },
    // File > Open Project… and File > Switch Project… are one action (mac-app.md §5.4): ask for
    // a folder with the current window still open, and switch to it if one is chosen. Choosing a
    // row of File > Open Recent skips the picker and goes straight to `switchTo`. All three end
    // in `switchTo`, so there is exactly one code path for "get a new project's window"
    // (mac-app.md §5.4's own "the shell still owns exactly one window at a time").
    onOpenProject: () => {
      runInBackground(openFromPicker());
    },
    onSwitchProject: () => {
      runInBackground(openFromPicker());
    },
    onOpenRecent: (path) => {
      runInBackground(switchTo(path));
    },
    onSlash: (verb) => {
      fireSlash(win, verb).catch(() => {
        // The page's own affair to have failed silently at (no focusable composer right now) —
        // mirrors `navigation.js`'s own `openExternal(url).catch(() => {})`.
      });
    },
    onClickHook: (selector) => {
      fireClickHook(win, selector).catch(() => {});
    },
  };

  /** @param {import("./menu.js").MenuState} state */
  function rebuild(state) {
    Menu.setApplicationMenu(
      Menu.buildFromTemplate(menuTemplate({ ...state, recentProjects: recentMenuEntries }, actions)),
    );
  }

  // Installed once, synchronously, with the honest "nothing is ready yet" state — the first
  // poll tick (`startLiveWindowPolling`, below) refreshes it against whatever the page actually
  // renders.
  rebuild({ sessionStatus: "none", approval: "none" });

  return rebuild;
}

/**
 * mac-app-plan.md Task 7: macOS-only application of `applyBadgeState`'s (pure) output —
 * `app.dock`/`Notification` are both no-ops or `undefined` off macOS (mac-app.md §4.4,
 * Constraint 7a), so this is the ONE place either is called from, guarded once rather than at
 * every call site. `badge: null` clears the dock badge — Electron's `Dock` has `setBadge`/
 * `getBadge` but no separate `clearBadge` (`electron/node_modules/electron/electron.d.ts`
 * confirms only the two), so clearing is `setBadge("")`.
 *
 * @param {string | null} badge
 * @param {{ title: string, body: string } | null} notify
 * @returns {void}
 */
function applyBadgeAction(badge, notify) {
  if (process.platform !== "darwin") {
    return;
  }
  app.dock?.setBadge(badge ?? "");
  if (notify !== null) {
    new Notification({ title: notify.title, body: notify.body }).show();
  }
}

/**
 * mac-app-plan.md Task 7: the ONE `setInterval` in the whole app (the coordinator's brief —
 * `menu.js`'s own former poll is retired, see its header comment). `badge.js`'s `pollLoop` reads
 * the page's `data-*` attributes once per tick and hands back the RAW result (no
 * interpretation — `pollLoop`'s own doc); this function does the two things that raw result
 * feeds:
 *
 *  1. Derives `turnEndReason` from `data-turn`'s `running -> idle` transition across ticks
 *     (`badge.js`'s header comment explains why this lives HERE and not in `badge.js` itself —
 *     it needs the PREVIOUS tick, which a single stateless `executeJavaScript` read cannot
 *     supply on its own), builds this tick's `BadgeSnapshot`, and runs `applyBadgeState` against
 *     the previous one — fresh closure state per call, so a project switch (a new `win`, a new
 *     call to this function) starts with no carried-over badge/notification history from the
 *     window that just closed.
 *  2. Refreshes the native menu via `rebuildMenu` — `readMenuState`'s own separate
 *     `executeJavaScript` call, Task 3's original job, now driven by this tick instead of its
 *     own retired timer.
 *
 * Exactly one poll ever runs: this stops whichever window's poll is still ticking before it starts
 * this window's, so a project switch cannot leave the old window's timer behind — a tick against a
 * closed window would throw. (`window-all-closed` stops it too, for the last window.)
 *
 * @param {import("electron").BrowserWindow} win
 * @param {(state: import("./menu.js").MenuState) => void} rebuildMenu
 * @returns {void}
 */
function startLiveWindowPolling(win, rebuildMenu) {
  stopPoll();

  /** Raw `data-turn` value as of the previous tick; `"idle"` before the first tick ever runs so
   * a turn that happens to already be `"running"` on that first read cannot be mistaken for one
   * that just ended (there is no earlier `"running"` tick to transition FROM). */
  let previousTurn = "idle";
  /** @type {import("./badge.js").BadgeSnapshot | null} */
  let previousBadgeSnapshot = null;

  const stop = pollLoop(win, BADGE_POLL_INTERVAL_MS, (raw) => {
    const turnEndReason = previousTurn === "running" && raw.turn === "idle" ? "idle" : null;
    previousTurn = raw.turn;

    /** @type {import("./badge.js").BadgeSnapshot} */
    const badgeSnapshot = {
      approvalOpen: raw.approval === "open" ? "true" : null,
      turnEndReason,
      connected: raw.connected,
    };
    const { badge, notify } = applyBadgeState(previousBadgeSnapshot, badgeSnapshot);
    previousBadgeSnapshot = badgeSnapshot;
    applyBadgeAction(badge, notify);

    rebuildMenu({ sessionStatus: raw.sessionStatus, approval: raw.approval });
  });

  stopPoll = stop;
}

/**
 * `installMenu` + `startLiveWindowPolling`, together — every call site below wants both, in this
 * order (the menu must exist before its first refresh), so this is the one place that pairing is
 * written rather than repeated three times.
 *
 * @param {import("electron").BrowserWindow} win
 * @returns {void}
 */
function installMenuAndPoll(win) {
  const rebuildMenu = installMenu(win);
  startLiveWindowPolling(win, rebuildMenu);
}

/**
 * The environment `spawnGui` starts the daemon with (mac-app.md §5.1, ruling of 2026-10-05). Not
 * packaged, that is `process.env` as it is: the dev shell is started from a terminal and keeps the
 * `PATH` it has. Packaged, a Finder or Dock launch carries launchd's bare `PATH`, which the daemon
 * hands on to the agent's bash tool, hooks and stdio MCP servers, so `PATH` is replaced with the
 * user's login shell's (`shellPath.js`). That lookup runs once per launch (`loginShellPath` holds
 * it) and nothing else from the shell is taken. If it fails the launch `PATH` stays and one line
 * says why. Never rejects.
 *
 * @returns {Promise<NodeJS.ProcessEnv>}
 */
async function daemonEnv() {
  if (!app.isPackaged) {
    return process.env;
  }
  loginShellPath ??= resolveLoginShellPath({
    env: process.env,
    userShell: osUserShell(),
    run: runCommand,
    timeoutMs: LOGIN_SHELL_PATH_TIMEOUT_MS,
    onFailure: (reason) => {
      console.error(`hephaestus: could not read PATH from the login shell (${reason}); keeping the launch PATH`);
    },
  });
  const path = await loginShellPath;
  return path === null ? process.env : { ...process.env, PATH: path };
}

/**
 * The spawn half of opening a project: `spawnGui` against ONE candidate directory, resolving with
 * the daemon's URL or a typed failure. It touches no window, no menu and no window or project state
 * (`daemonEnv`'s once-per-launch `PATH` lookup aside). That is the point of the split (2026-10-04): a
 * project SWITCH starts the new daemon with the old window still on screen and acts on the result
 * only afterwards (`switchTo`).
 *
 * @param {string} cwd
 * @returns {Promise<{ ok: true, url: string } | { ok: false, failure: import("./gui.js").GuiSpawnFailure }>}
 */
async function spawnProject(cwd) {
  // mac-app.md §5.1: the packaging object is plain data — `resolveBinary`'s (via `gui.js`'s
  // `spawnGui`) new third rung, tried between `$HEPHAESTUS_BIN` and `$PATH`. `gui.js` imports no
  // Electron module; `app.isPackaged`/`process.resourcesPath` are read here, in `main.js`, and
  // passed down the same way `env` already is.
  const packaging = { isPackaged: app.isPackaged, resourcesPath: process.resourcesPath };
  // Before the `try`, which turns a throw into a `GuiSpawnFailure`: `daemonEnv` never rejects.
  const inherited = await daemonEnv();
  // This bounds the advertised weights of a voluntary preload. Leave at
  // least a quarter of physical RAM for macOS, the context and other apps.
  const maximum = Math.floor(totalmem() * 0.75);
  const requested = Number(inherited.HEPH_PRELOAD_MAX_BYTES);
  const budget = Number.isSafeInteger(requested) && requested >= 0 ? Math.min(requested, maximum) : maximum;
  const env = { ...inherited, HEPH_PRELOAD_MAX_BYTES: String(budget) };

  try {
    return { ok: true, url: await spawnGui({ cwd, env, packaging }) };
  } catch (error) {
    return { ok: false, failure: /** @type {import("./gui.js").GuiSpawnFailure} */ (error) };
  }
}

/**
 * `path` as `addRecentProject` and the daemon registry see it: symlinks resolved (macOS's `/tmp` is
 * `/private/tmp`). A path that cannot be resolved — the folder is gone — falls back to its plain
 * absolute form instead of throwing. Callers only compare it or hand it on: telling the human a
 * folder is gone is `switchTo`'s `existsSync` check, made before anything is spawned.
 *
 * @param {string} path
 * @returns {string}
 */
function canonicalPath(path) {
  try {
    return realpathSync(path);
  } catch {
    return resolvePath(path);
  }
}

/**
 * Moves `cwd` to the front of the recents list (mac-app.md §5.4). A failure to write the list — a
 * full disk, a read-only profile — is logged and otherwise ignored: the project is open and
 * working, and one lost recents entry is not worth the window. The write used to come after
 * `installMenuAndPoll`, so a throw there still left a working window; it now comes before it (the
 * menu's File > Open Recent rows are built from what it saved), so it is caught here to keep that
 * true.
 *
 * @param {string} cwd
 * @returns {void}
 */
function recordRecentProject(cwd) {
  const userDataPath = app.getPath("userData");
  try {
    saveRecents(userDataPath, addRecentProject(loadRecents(userDataPath), cwd));
  } catch (error) {
    console.error(`hephaestus: could not record ${cwd} as a recent project: ${errorText(error)}`);
  }
}

/**
 * Takes `path` out of the recents list and refreshes File > Open Recent's cached rows: what
 * `switchTo` does with a recent project whose folder has vanished, so it stops being offered. Like
 * `recordRecentProject`, a failure to write the file is logged and nothing more — the alert the human
 * is about to read is the answer to what they did, and `projectMenuEntries` skips a folder that is
 * gone anyway, so the row stays out of both menus even when the file could not be rewritten.
 *
 * @param {string} path the entry as the list holds it (a File > Open Recent row's own path)
 * @returns {void}
 */
function forgetRecentProject(path) {
  const userDataPath = app.getPath("userData");
  try {
    saveRecents(userDataPath, removeRecentProject(loadRecents(userDataPath), path));
  } catch (error) {
    console.error(`hephaestus: could not remove ${path} from the recent projects: ${errorText(error)}`);
  }
  refreshRecentMenuEntries();
}

/**
 * The show half of opening a project: a window for `url`, wired and registered. It is everything
 * `openProjectWindow` used to do once `spawnGui` had resolved — create the window, wire its
 * navigation policy, install crash handling, the menu and the poll, and record `cwd` in the recents
 * list (mac-app.md §5.4, including for the plain dev-shell `process.cwd()` rung, which costs
 * nothing and means `electron .` usage builds up a usable list too) — plus two things the
 * in-window project switcher needs (2026-10-04):
 *
 *  - `url` is loaded with the project-menu launch flag (`withProjectMenuFlag`), which tells the
 *    page that a project menu can be requested, and the window is wired to answer that request
 *    (`showProjectMenu`).
 *  - `bounds`, when given, are handed to `createWindow`, which creates the window with them: a switch
 *    opens the next project where the last one was, never at the default size first. Startup passes
 *    none and gets the default size.
 *
 * Installing the menu and the poll stops the previous window's poll first
 * (`startLiveWindowPolling`). Closing the previous window is the CALLER's job (`switchTo`), after
 * this returns.
 *
 * @param {string} url what `spawnGui` resolved with. It carries the credential: never logged.
 * @param {string} cwd
 * @param {import("electron").Rectangle} [bounds]
 * @returns {import("electron").BrowserWindow}
 */
function showProjectWindow(url, cwd, bounds) {
  // Global Constraint 3: never log `url` itself — only the cwd and the origin, matching spec
  // §3.2's own rule ("The shell logs 'started a daemon for <cwd>' and the origin, never the
  // fragment"). `new URL(url).origin` carries no credential; the fragment is not part of `origin`.
  const origin = new URL(url).origin;
  console.log(`hephaestus: started a daemon for ${cwd}`);
  console.log(`hephaestus: origin ${origin}`);

  const win = createWindow(withProjectMenuFlag(url), bounds);
  wire(win, origin, { onProjectMenu: (point) => showProjectMenu(win, point) });
  showCrashInstead(win);

  recordRecentProject(cwd);
  setCurrentWindow(win, canonicalPath(cwd));
  installMenuAndPoll(win);
  return win;
}

/**
 * Startup's way to open one candidate project directory: the spawn half, and on success the show
 * half. On success it also records `cwd` in the recents list (`showProjectWindow`).
 *
 * @param {string} cwd
 * @returns {Promise<{ ok: true } | { ok: false, failure: import("./gui.js").GuiSpawnFailure }>}
 */
async function openProjectWindow(cwd) {
  const spawned = await spawnProject(cwd);
  if (!spawned.ok) {
    return spawned;
  }
  showProjectWindow(spawned.url, cwd);
  return { ok: true };
}

/**
 * The OS folder picker (mac-app.md §5.4), shared by startup's third rung and by `openFromPicker`.
 *
 * A wrapper arrow, not `dialog.showOpenDialog` passed directly: Electron's own type carries a
 * SECOND overload (`(browserWindow, options)`), and TypeScript's overloaded-function
 * assignability check picks that one when comparing directly against `DialogFn`'s single
 * one-argument signature. The wrapper selects the one-argument overload explicitly, which is
 * the exact call mac-app.md §5.4 specifies (`dialog.showOpenDialog({ properties:
 * ["openDirectory"] })`, no owning window passed).
 *
 * @returns {Promise<string | null>} the chosen directory, or `null` if the human canceled
 */
function pickProjectDirectory() {
  return chooseProjectDirectory((options) =>
    dialog.showOpenDialog(/** @type {import("electron").OpenDialogOptions} */ (options)),
  );
}

/**
 * The startup launch sequence mac-app-plan.md Task 6 adds: picker -> `spawnGui` -> `createWindow`,
 * run once, by `main()`. Three rungs, first success wins:
 *
 *   1. `process.cwd()` — the dev-shell's own EXISTING behavior (`electron .`/`npm start` run
 *      from inside a project directory), unchanged: tried first, and if `spawnGui` succeeds,
 *      this counts as "a project already chosen" (mac-app.md §5.4) and the picker never shows.
 *   2. The most recent entry in `recent-projects.json`, if any — lets a packaged app's ordinary
 *      double-click reopen the last project without forcing the native picker on every launch.
 *      (mac-app.md §5.4 names the recents list as a File > Open Recent submenu for explicitly
 *      picking an OLDER entry; auto-trying the newest one first here is this task's own reading
 *      of "no project is already chosen" for a packaged app's *normal*, repeat launch — recorded
 *      here as a decision, not assumed uncontroversial.)
 *   3. The native picker (`pickProjectDirectory`) — mac-app.md §5.4's own ruling, shown when
 *      neither of the above produced a usable project: "no cwd argument" (rung 1 hit
 *      `cwd-refused` — a packaged `.app`'s own launch cwd, or a dev-shell run from `/`/`$HOME`)
 *      "/ no recent" (rung 2 was empty, or its own project no longer resolves).
 *
 * A rung-1 failure that is NOT `cwd-refused` (binary missing, spawn error, …) is a real error
 * for an explicit project cwd and is shown as a failure window immediately, rather than falling
 * through to what would look like a fresh first-run picker. A rung-3 (picker) failure — the
 * guard can still refuse the human's own choice, e.g. their home directory — is also shown as a
 * failure window: "the picker does not bypass §2.5's protection" (mac-app.md §5.4).
 *
 * Switching projects does not come back through here. Until 2026-10-04, File > Open Project… and
 * Switch Project… closed the window and re-ran this sequence with the first two rungs skipped
 * (so the project just closed, which is `recents[0]`, was not silently reopened). They now call
 * `openFromPicker`/`switchTo`, which keep the current window until the next one is ready, and
 * the two skip options went with them.
 *
 * @returns {Promise<boolean>} whether a window ended up open
 */
async function runLaunchSequence() {
  const cwdResult = await openProjectWindow(process.cwd());
  if (cwdResult.ok) {
    return true;
  }
  if (cwdResult.failure.kind !== "cwd-refused") {
    const win = openFailureWindow(cwdResult.failure);
    showCrashInstead(win);
    installMenuAndPoll(win);
    return true;
  }
  // Fall through: no USABLE cwd argument.

  const userDataPath = app.getPath("userData");
  const recents = loadRecents(userDataPath);
  if (recents.length > 0) {
    const recentPath = /** @type {string} */ (recents[0]);
    const recentResult = await openProjectWindow(recentPath);
    if (recentResult.ok) {
      return true;
    }
    // The most recent project no longer resolves, or is now refused — fall through to the
    // picker rather than showing a failure window for a project the human did not just
    // explicitly (re-)choose.
  }

  const chosen = await pickProjectDirectory();
  if (chosen === null) {
    return false;
  }
  const chosenResult = await openProjectWindow(chosen);
  if (!chosenResult.ok) {
    const win = openFailureWindow(chosenResult.failure);
    showCrashInstead(win);
    installMenuAndPoll(win);
  }
  return true;
}

/**
 * File > Open Project…/Switch Project…, and the project popup's "Open Folder…" (mac-app.md §5.4).
 * Shows the folder picker with the CURRENT WINDOW STILL OPEN. Cancel changes nothing — that is the
 * bug this replaces: the old handler closed the window first, so canceling the picker quit the
 * app. A chosen folder goes to `switchTo`.
 *
 * Asking again while the picker is already up, or while a switch is starting a daemon, does
 * nothing: a second picker would stack on the first, and a folder chosen during a switch would be
 * dropped by `switchTo`'s own guard after the human had gone to the trouble of picking it.
 *
 * @returns {Promise<void>}
 */
async function openFromPicker() {
  if (pickerOpen || switchingProject) {
    return;
  }
  pickerOpen = true;
  /** @type {string | null} */
  let chosen = null;
  try {
    chosen = await pickProjectDirectory();
  } finally {
    pickerOpen = false;
  }
  if (chosen !== null) {
    await switchTo(chosen);
  }
}

/**
 * Raises `win`: a minimized window is restored first.
 *
 * @param {import("electron").BrowserWindow} win
 * @returns {void}
 */
function focusWindow(win) {
  if (win.isMinimized()) {
    win.restore();
  }
  win.focus();
}

/**
 * Tells the human a project would not open, as an alert on the window they are still looking at.
 * `detail` is the reason: either a `GuiSpawnFailure`'s `message` — `gui.js`'s own, already
 * credential-scrubbed text, the same text the startup failure window shows, and never a URL — or the
 * shell's own sentence for a folder that is gone (`switchTo`).
 *
 * @param {import("electron").BrowserWindow | null} owner the window the alert hangs off, when there is one
 * @param {string} path the folder that would not open
 * @param {string} detail
 * @returns {Promise<void>}
 */
async function showSwitchFailure(owner, path, detail) {
  /** @type {import("electron").MessageBoxOptions} */
  const options = {
    type: "warning",
    message: `Couldn't open ${basename(path) || path}`,
    detail,
  };
  if (owner === null) {
    await dialog.showMessageBox(options);
  } else {
    await dialog.showMessageBox(owner, options);
  }
}

/**
 * Switches the shell to the project at `path` (mac-app.md §5.4 "Switching projects without
 * quitting"). One path for every way of asking: a folder from the picker, a File > Open Recent
 * row, a row of the in-window project popup. The order is the point:
 *
 *   1. The project that is already open: focus its window and stop.
 *   2. A folder that no longer exists — a recent project deleted or moved since it was recorded, which
 *      File > Open Recent's cached rows can still offer: an alert saying so, the entry dropped from
 *      the recents list (`forgetRecentProject`), and nothing spawned. `spawnGui` does not check its
 *      cwd, so without this the failure would read as a missing binary ("could not spawn …
 *      ENOENT"). The human keeps the window and the project they had.
 *   3. Start the new project's daemon (`spawnProject`) with the current window UNTOUCHED. If that
 *      fails the human gets an alert (`showSwitchFailure`) and keeps the window and the project
 *      they had.
 *   4. On success, open the new window at the old window's bounds (it is created there, so it never
 *      shows at the default size first), install its menu and poll (stopping the old poll first —
 *      exactly one poll ever runs), and only then close the old window. So the window count goes
 *      from one to two to one and never reaches zero: `window-all-closed`'s quit cannot fire
 *      mid-switch, and "one window at a time" (electron-shell.md §4.1) holds at every instant a
 *      person could see.
 *
 * Closing the old window does not touch its daemon (electron-shell.md §4.2 holds exactly as
 * written: nothing here signals any child process). The daemon idles out on its own.
 *
 * Re-entrant-safe: a second request while one is in flight is a no-op, not a second daemon start
 * racing the first.
 *
 * @param {string} path
 * @returns {Promise<void>}
 */
async function switchTo(path) {
  if (switchingProject) {
    return;
  }
  switchingProject = true;
  try {
    const previous = currentWindow !== null && !currentWindow.isDestroyed() ? currentWindow : null;

    if (previous !== null && currentCwd !== null && canonicalPath(path) === currentCwd) {
      focusWindow(previous);
      return;
    }

    if (!existsSync(path)) {
      forgetRecentProject(path);
      await showSwitchFailure(previous, path, `The folder no longer exists:\n${path}`);
      return;
    }

    const spawned = await spawnProject(path);
    if (previous !== null && previous.isDestroyed()) {
      // The window that asked was closed while the daemon was starting. It was the last window
      // (`window-all-closed` has already asked the app to quit), so there is nothing to switch
      // and nobody left to tell.
      return;
    }
    if (!spawned.ok) {
      await showSwitchFailure(previous, path, spawned.failure.message);
      return;
    }

    showProjectWindow(spawned.url, path, previous?.getBounds());
    if (previous !== null) {
      applyBadgeAction(null, null); // the old window's badge describes a window about to be gone.
      previous.close();
    }
  } finally {
    switchingProject = false;
  }
}

/**
 * The native project menu the page asked for (`wire`'s `onProjectMenu`; electron-shell.md §5.2's
 * amendment of 2026-10-04). Pops up at the requested point in `win`: the recent projects, with the
 * current one checked, a separator, and "Open Folder…" (showing ⌘O, which the File menu's
 * "Open Project…" already registers — hence `registerAccelerator: false`, or the two would fight
 * over one key). Choosing a project calls `switchTo`; "Open Folder…" calls `openFromPicker`.
 *
 * What the page may cause is exactly this: a menu built from the SHELL's own recents list, whose
 * every row leads to the shell's own `switchTo`. The request carries a position and nothing else, no
 * value is handed back, and the page cannot name a project or a path. So the request is ignored
 * unless it is plausible a person made it: not while another popup is open, not while a switch
 * is starting a daemon, and not unless the window has focus.
 *
 * The rows are read fresh each time, not from `recentMenuEntries`, so the list is current at the
 * moment it is shown. `(x, y)` arrive in CSS pixels of the viewport; `Menu.popup` wants window
 * coordinates, which differ by the page's zoom factor (View > Zoom In/Out), so they are scaled by
 * it. With no usable position the popup opens at the mouse cursor.
 *
 * @param {import("electron").BrowserWindow} win
 * @param {import("./project.js").ProjectMenuPoint | null} point
 * @returns {void}
 */
function showProjectMenu(win, point) {
  if (projectMenuOpen || switchingProject || win.isDestroyed() || !win.isFocused()) {
    return;
  }

  const entries = projectMenuEntries(loadRecents(app.getPath("userData")), currentCwd, existsSync, homedir());
  const template = recentProjectItems(entries, (path) => {
    runInBackground(switchTo(path));
  });
  if (template.length > 0) {
    template.push({ type: "separator" });
  }
  template.push({
    label: "Open Folder…",
    accelerator: "CmdOrCtrl+O",
    registerAccelerator: false,
    click: () => {
      runInBackground(openFromPicker());
    },
  });

  /** @type {import("electron").PopupOptions} */
  const popupOptions = {
    window: win,
    callback: () => {
      projectMenuOpen = false;
    },
  };
  if (point !== null) {
    const zoom = win.webContents.getZoomFactor();
    popupOptions.x = Math.round(point.x * zoom);
    popupOptions.y = Math.round(point.y * zoom);
  }

  projectMenuOpen = true;
  try {
    Menu.buildFromTemplate(template).popup(popupOptions);
  } catch (error) {
    projectMenuOpen = false;
    throw error;
  }
}

/**
 * Menu and popup clicks start an async action and have nowhere to wait for it. This is the one
 * place a rejection from such an action ends up: logged, never thrown into the event loop. The
 * failures to expect (a folder that will not open) never reach it — `switchTo` answers those with
 * an alert — so whatever arrives here is a defect in the orchestration itself.
 *
 * @param {Promise<void>} work
 * @returns {void}
 */
function runInBackground(work) {
  work.catch((error) => {
    console.error(`hephaestus: project switch failed: ${errorText(error)}`);
  });
}

/**
 * @param {unknown} error
 * @returns {string}
 */
function errorText(error) {
  return error instanceof Error ? error.message : String(error);
}

async function main() {
  // `HEPH_ELECTRON_USER_DATA` (2026-10-04): a scratch `userData` for tests and dev runs, so they do
  // not write their temp project folders into the real recent-projects list (the e2e specs set it to a
  // fresh directory per launch). It goes before `app.whenReady()`, so nothing has read `userData` yet,
  // and the directory is created first because `setPath` throws for one that does not exist. Unset,
  // empty or relative, nothing happens and Electron's own default stands (`project.js`'s
  // `userDataOverride`).
  const userData = userDataOverride(process.env);
  if (userData !== null) {
    mkdirSync(userData, { recursive: true });
    app.setPath("userData", userData);
  }

  await app.whenReady();
  const opened = await runLaunchSequence();
  if (!opened) {
    // First launch, no usable cwd, no recents, and the picker was canceled — nothing to show
    // and no window was ever created, so `window-all-closed` will never fire for this run; quit
    // explicitly instead of leaving the process alive with nothing open.
    app.quit();
  }
}

main().catch((error) => {
  // A defect in the orchestration above itself, not a typed `GuiSpawnFailure` (caught inline
  // above) — there is no window to show it in, so this is the one place a bare `console.error`
  // is correct rather than a leak: `spawnGui`'s settled promise is the only thing in this module
  // that ever holds the credential, and it has already settled (resolved or rejected) by the
  // time this catch could run.
  console.error("hephaestus: fatal startup error:", error);
});
