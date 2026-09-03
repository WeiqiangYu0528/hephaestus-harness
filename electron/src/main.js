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
// (`fireSlash`/`fireClickHook`/`fireApprovalKey`).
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
// with a RE-RUNNABLE launch sequence (`runLaunchSequence`, below) — the same picker -> spawnGui
// -> createWindow shape run once at startup and again, in the same process, from File > Switch
// Project…. See that function's own doc for the three rungs (existing cwd -> most recent ->
// native picker) and `switchProject`'s doc for how a close-then-reopen avoids tripping the
// dev-shell's own "quit when the last window closes" ruling (electron-shell.md §4.2) on the
// transient zero-window instant between closing the old window and opening the new one.
import { app, dialog, Menu, Notification } from "electron";

import { applyBadgeState, BADGE_POLL_INTERVAL_MS, pollLoop } from "./badge.js";
import { failureDocument } from "./failure.js";
import { spawnGui } from "./gui.js";
import { fireApprovalKey, fireClickHook, fireSlash, menuTemplate, readMenuState } from "./menu.js";
import { wire } from "./navigation.js";
import { addRecentProject, chooseProjectDirectory, loadRecents, saveRecents } from "./project.js";
import { createWindow } from "./window.js";

/** Set by `startLiveWindowPolling` below; called from `window-all-closed` so the ONE poll
 * interval never outlives its window. A plain module-level variable, not a class, because there
 * is exactly one window (§4.1) and therefore exactly one poll to ever stop. Renamed from Task
 * 3's original `stopMenuPoll` — the same timer now stops both the menu refresh and the badge
 * poll, so a name naming only the menu half would be stale. */
let stopPoll = () => {};

/** The shell's one window (§4.1), tracked here (not just a local in `main()`) so
 * `switchProject` (Task 6) can close it. `null` before the first window opens and, briefly,
 * while a switch is in flight between closing the old window and creating the new one. */
/** @type {import("electron").BrowserWindow | null} */
let currentWindow = null;

/** True only DURING `switchProject`'s close-then-reopen below — see `window-all-closed`'s own
 * comment for why this exists at all. */
let switchingProject = false;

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
  if (switchingProject) {
    // mac-app.md §5.4: "Switch Project…" closes the current window and re-runs the SAME launch
    // sequence in this process, producing a new single window rather than a second one — the
    // window count reaching zero here, between `switchProject`'s `close()` and its own call
    // into `runLaunchSequence`, is that close-then-reopen's own implementation detail, not a
    // real "last window closed." `switchProject` quits explicitly if it ends with no window at
    // all (the picker was canceled mid-switch), so this is never a silent way to keep the
    // process alive with nothing to show for it.
    return;
  }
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
  const win = createWindow(url);
  currentWindow = win;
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
 * @param {import("electron").BrowserWindow} win
 * @returns {(state: import("./menu.js").MenuState) => void} `rebuild` — call it with a fresh
 *   `MenuState` to refresh the installed menu's `enabled` flags.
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
    // mac-app-plan.md Task 6: both File > Open Project… and File > Switch Project… drive the
    // SAME close-current-window-and-rerun-the-launch-sequence action — see `switchProject`'s own
    // doc below. One handler, not two, so there is exactly one code path for "get a new
    // project's window" (mac-app.md §5.4's own "the shell still owns exactly one window at a
    // time").
    onOpenProject: () => {
      switchProject();
    },
    onSwitchProject: () => {
      switchProject();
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
    onApprovalKey: (key) => {
      fireApprovalKey(win, key);
    },
  };

  /** @param {import("./menu.js").MenuState} state */
  function rebuild(state) {
    Menu.setApplicationMenu(Menu.buildFromTemplate(menuTemplate(state, actions)));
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
 * @param {import("electron").BrowserWindow} win
 * @param {(state: import("./menu.js").MenuState) => void} rebuildMenu
 * @returns {void}
 */
function startLiveWindowPolling(win, rebuildMenu) {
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
 * Attempts `spawnGui` against ONE candidate project directory and, on success, opens the
 * shell's window for it — everything `main()`'s original single-shot body used to do inline
 * (navigation wiring, crash handling, the menu, the "started a daemon for…" log lines), now
 * shared by every rung of {@link runLaunchSequence} below. On success, also records `cwd` in
 * the recents list (mac-app.md §5.4) — including the plain dev-shell `process.cwd()` rung,
 * which costs nothing and means `electron .` usage builds up a usable recents list too.
 *
 * @param {string} cwd
 * @returns {Promise<{ ok: true } | { ok: false, failure: import("./gui.js").GuiSpawnFailure }>}
 */
async function openProjectWindow(cwd) {
  // mac-app.md §5.1: the packaging object is plain data — `resolveBinary`'s (via `gui.js`'s
  // `spawnGui`) new third rung, tried between `$HEPHAESTUS_BIN` and `$PATH`. `gui.js` imports no
  // Electron module; `app.isPackaged`/`process.resourcesPath` are read here, in `main.js`, and
  // passed down the same way `env` already is.
  const packaging = { isPackaged: app.isPackaged, resourcesPath: process.resourcesPath };

  /** @type {string} */
  let url;
  try {
    url = await spawnGui({ cwd, env: process.env, packaging });
  } catch (error) {
    return { ok: false, failure: /** @type {import("./gui.js").GuiSpawnFailure} */ (error) };
  }

  // Global Constraint 3: never log `url` itself — only the cwd and the origin, matching spec
  // §3.2's own rule ("The shell logs 'started a daemon for <cwd>' and the origin, never the
  // fragment"). `new URL(url).origin` carries no credential; the fragment is not part of `origin`.
  const origin = new URL(url).origin;
  console.log(`hephaestus: started a daemon for ${cwd}`);
  console.log(`hephaestus: origin ${origin}`);

  const win = createWindow(url);
  currentWindow = win;
  wire(win, origin);
  showCrashInstead(win);
  installMenuAndPoll(win);

  const userDataPath = app.getPath("userData");
  saveRecents(userDataPath, addRecentProject(loadRecents(userDataPath), cwd));

  return { ok: true };
}

/**
 * The re-runnable launch sequence mac-app-plan.md Task 6 adds: picker -> `spawnGui` ->
 * `createWindow`, callable both at startup and from File > Switch Project…/Open Project….
 * Three rungs, first success wins:
 *
 *   1. `process.cwd()` — the dev-shell's own EXISTING behavior (`electron .`/`npm start` run
 *      from inside a project directory), unchanged: tried first, and if `spawnGui` succeeds,
 *      this counts as "a project already chosen" (mac-app.md §5.4) and the picker never shows.
 *      Skipped when `options.skipCwdRung` is set.
 *   2. The most recent entry in `recent-projects.json`, if any — lets a packaged app's ordinary
 *      double-click reopen the last project without forcing the native picker on every launch.
 *      (mac-app.md §5.4 names the recents list as a File > Open Recent submenu for explicitly
 *      picking an OLDER entry; auto-trying the newest one first here is this task's own reading
 *      of "no project is already chosen" for a packaged app's *normal*, repeat launch — recorded
 *      here as a decision, not assumed uncontroversial.) Skipped when `options.skipRecentsRung`
 *      is set.
 *   3. The native picker (`chooseProjectDirectory`) — mac-app.md §5.4's own ruling, shown when
 *      neither of the above produced a usable project: "no cwd argument" (rung 1 hit
 *      `cwd-refused` — a packaged `.app`'s own launch cwd, or a dev-shell run from `/`/`$HOME`)
 *      "/ no recent" (rung 2 was empty, or its own project no longer resolves, or was skipped).
 *
 * `switchProject` below passes BOTH `skipCwdRung` and `skipRecentsRung`: File > Switch
 * Project…/Open Project… is an explicit request for a picker, and rung 2 alone is not enough to
 * guarantee one — right after opening a project, THAT project IS `recents[0]` (`openProjectWindow`
 * records it on every success, including rung 1), so skipping only the cwd rung would make
 * "Switch Project…" silently reopen the very project being switched away from instead of asking.
 * Skipping rung 2 as well is what actually forces the picker to show every time a human asks for
 * one — found by hand while wiring this file's own by-hand smoke run (mac-app-plan.md Task 6):
 * the naive `{ skipCwdRung: true }`-only version re-opened the same project's already-running
 * daemon (proven harmless by `hephaestus gui`'s own find-or-start, Global Constraint 6 — but the
 * picker never appeared, which is the whole point of the menu item).
 *
 * A rung-1 failure that is NOT `cwd-refused` (binary missing, spawn error, …) is a real error
 * for an explicit project cwd and is shown as a failure window immediately, rather than falling
 * through to what would look like a fresh first-run picker. A rung-3 (picker) failure — the
 * guard can still refuse the human's own choice, e.g. their home directory — is also shown as a
 * failure window: "the picker does not bypass §2.5's protection" (mac-app.md §5.4).
 *
 * @param {{ skipCwdRung?: boolean, skipRecentsRung?: boolean }} [options]
 * @returns {Promise<boolean>} whether a window ended up open
 */
async function runLaunchSequence(options = {}) {
  if (!options.skipCwdRung) {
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
  }

  const userDataPath = app.getPath("userData");
  const recents = options.skipRecentsRung ? [] : loadRecents(userDataPath);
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

  // A wrapper arrow, not `dialog.showOpenDialog` passed directly: Electron's own type carries a
  // SECOND overload (`(browserWindow, options)`), and TypeScript's overloaded-function
  // assignability check picks that one when comparing directly against `DialogFn`'s single
  // one-argument signature. The wrapper selects the one-argument overload explicitly, which is
  // the exact call mac-app.md §5.4 specifies (`dialog.showOpenDialog({ properties:
  // ["openDirectory"] })`, no owning window passed).
  const chosen = await chooseProjectDirectory((options) =>
    dialog.showOpenDialog(/** @type {import("electron").OpenDialogOptions} */ (options)),
  );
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
 * File > Open Project…/Switch Project…'s handler (mac-app.md §5.4 "Switching projects without
 * quitting"). Closes the CURRENT window first — which, unchanged, does not touch the daemon
 * (§4.2's ruling holds exactly as written: nothing here signals any child process) — then
 * re-runs {@link runLaunchSequence} with BOTH `skipCwdRung` and `skipRecentsRung` set: a menu
 * click is an explicit request to SEE the picker, and `runLaunchSequence`'s own doc explains why
 * skipping only the cwd rung is not enough (the project just closed is `recents[0]`, so rung 2
 * would silently reopen it). `switchingProject` (module-level, above) suppresses
 * `window-all-closed`'s own `app.quit()` for the transient zero-window instant between the
 * `close()` below and the new window `runLaunchSequence` opens.
 *
 * Re-entrant-safe: a second click while a switch is already in flight is a no-op, not a second
 * concurrent close-and-reopen racing the first.
 *
 * @returns {Promise<void>}
 */
async function switchProject() {
  if (switchingProject) {
    return;
  }
  switchingProject = true;
  try {
    stopPoll();
    applyBadgeAction(null, null); // same reasoning as `window-all-closed`'s own clear, above.
    const closing = currentWindow;
    currentWindow = null;
    if (closing !== null && !closing.isDestroyed()) {
      closing.close();
    }
    const opened = await runLaunchSequence({ skipCwdRung: true, skipRecentsRung: true });
    if (!opened) {
      // The picker was canceled mid-switch: there is now no window at all, and
      // `window-all-closed`'s own `app.quit()` was deliberately suppressed above for this
      // close-then-reopen — quit explicitly by hand instead, rather than leaving the process
      // alive with no window, no menu, and no way to reach it.
      app.quit();
    }
  } finally {
    switchingProject = false;
  }
}

async function main() {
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
