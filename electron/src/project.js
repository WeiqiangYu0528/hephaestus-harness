// @ts-check
// The project picker and recents list (mac-app-plan.md Task 6; mac-app.md §5.4). Two
// independent pieces, split the same way `gui.js` splits `parseGuiOutput`/`resolveBinary`
// (pure) from `spawnGui` (impure, real process): `loadRecents`/`saveRecents`/`addRecentProject`
// touch only the filesystem (no Electron), and `chooseProjectDirectory` takes Electron's own
// `dialog.showOpenDialog` as an INJECTED parameter (`dialogFn`) rather than importing `dialog`
// itself -- the same seam-injection shape `crates/core`/`crates/server`'s `Clock` trait uses,
// cited here as the precedent this workspace already applies (mac-app-plan.md Task 6's own
// text), even though this is JSDoc-typed JS rather than Rust. No `import "electron"` at module
// scope anywhere in this file, for the identical reason `menu.js`'s header names: this module is
// loaded by `project.test.js` under plain `node --test`, never inside real Electron.
//
// 2026-10-04 (the in-window project switcher; electron-shell.md §5.2's amendment of that date) adds
// a third piece, three more pure functions: `withProjectMenuFlag` (the one fact the shell tells the
// page), `parseProjectMenuRequest` (the one request the page may make) and `projectMenuEntries`
// (what the native project menu lists). All three take their inputs as plain parameters -- the URL,
// the recents list, an `exists` predicate, the home directory -- so none of them reads the
// filesystem or the OS itself, and `project.test.js` runs them with no Electron and no temp dirs.
//
// Two small pure functions followed the same day: `removeRecentProject` (what a recent project whose
// folder has vanished is dropped with) and `userDataOverride` (the one environment variable the shell
// reads to move Electron's `userData` directory -- where the recents file lives -- so that tests and
// dev runs need not share the real one).
import { existsSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { basename, dirname, isAbsolute, join as joinPath, sep } from "node:path";

import { GUI_URL_PATTERN } from "./gui.js";

// -----------------------------------------------------------------------------------------------
// loadRecents / saveRecents -- plain JSON read/write under `app.getPath("userData")`
// -----------------------------------------------------------------------------------------------

/** The recents file's name, joined onto whatever `userDataPath` the caller passes
 * (`app.getPath("userData")` in real Electron, a temp dir in tests) -- mac-app.md §5.4's own
 * path: "a small JSON file at `app.getPath("userData")/recent-projects.json"`. */
const RECENTS_FILE_NAME = "recent-projects.json";

/**
 * PROVENANCE: NONE -- mac-app.md §5.4's own words: "`N` is a placeholder -- pick a small round
 * number (10) and record it as unmeasured, the same honesty §4.3 applies to the poll interval."
 * This task fixes the actual number: 10, unmeasured, the spec's own suggested round number, kept
 * rather than silently picking a different one.
 */
export const MAX_RECENT_PROJECTS = 10;

/**
 * @param {string} userDataPath
 * @returns {string}
 */
function recentsFilePath(userDataPath) {
  return joinPath(userDataPath, RECENTS_FILE_NAME);
}

/**
 * Reads the recents list. A missing file loads as an empty list, not an error -- the ordinary
 * first-run case (mac-app-plan.md Task 6 test 1), not a failure to report. A file that exists
 * but is corrupt (unparseable JSON, or valid JSON that is not an array of strings) degrades the
 * same way -- an empty list -- rather than throwing and blocking the picker from ever showing.
 *
 * @param {string} userDataPath
 * @returns {string[]}
 */
export function loadRecents(userDataPath) {
  const path = recentsFilePath(userDataPath);
  if (!existsSync(path)) {
    return [];
  }
  try {
    const parsed = JSON.parse(readFileSync(path, "utf8"));
    if (!Array.isArray(parsed)) {
      return [];
    }
    return parsed.filter((entry) => typeof entry === "string");
  } catch {
    return [];
  }
}

/**
 * Writes the recents list verbatim -- no capping, no deduping here; {@link addRecentProject}
 * owns both, so this function stays a plain, honest "write what I was given" primitive
 * (mac-app-plan.md Task 6's own `loadRecents`/`saveRecents` round-trip test). Creates
 * `userDataPath` itself if it does not exist yet (a fresh profile's first launch).
 *
 * @param {string} userDataPath
 * @param {string[]} list
 * @returns {void}
 */
export function saveRecents(userDataPath, list) {
  const path = recentsFilePath(userDataPath);
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, JSON.stringify(list, null, 2), "utf8");
}

/**
 * Pure-ish (touches the filesystem only to resolve realpaths -- no read/write of the recents
 * file itself, which stays `loadRecents`/`saveRecents`'s job). Returns a NEW list with
 * `chosenPath` moved (or added) to the front, deduplicated by realpath -- "a path reached two
 * different ways, e.g. via a symlink, dedupes" (mac-app.md §5.4), matching `gui.test.js`'s own
 * reason for realpath'ing temp dirs: macOS symlinks `/tmp` to `/private/tmp`, so a naive string
 * comparison would treat the same project as two different ones. Capped at
 * {@link MAX_RECENT_PROJECTS}, most-recent-first.
 *
 * An existing entry that no longer resolves (its directory was moved or deleted since it was
 * recorded) is kept, not silently dropped -- this function cannot prove it is or isn't the same
 * project as `chosenPath`, and losing a recents entry on an unrelated realpath failure would be
 * a surprising side effect of adding a DIFFERENT project.
 *
 * @param {string[]} list
 * @param {string} chosenPath
 * @returns {string[]}
 */
export function addRecentProject(list, chosenPath) {
  const resolved = realpathSync(chosenPath);
  const withoutMatch = list.filter((entry) => {
    try {
      return realpathSync(entry) !== resolved;
    } catch {
      return true;
    }
  });
  return [resolved, ...withoutMatch].slice(0, MAX_RECENT_PROJECTS);
}

/**
 * Pure. A NEW list without `path` -- what `main.js`'s `switchTo` writes back when a recent project's
 * folder has vanished, so the entry stops being offered. An exact string match, on every occurrence:
 * the entries are the realpaths `addRecentProject` stored, the caller hands back one of them (a File >
 * Open Recent row), and a folder that is gone has no realpath left to normalise another spelling
 * with. A path that is not in the list changes nothing.
 *
 * @param {string[]} list
 * @param {string} path
 * @returns {string[]}
 */
export function removeRecentProject(list, path) {
  return list.filter((entry) => entry !== path);
}

// -----------------------------------------------------------------------------------------------
// userDataOverride -- where `HEPH_ELECTRON_USER_DATA` moves Electron's `userData` directory
// -----------------------------------------------------------------------------------------------

/**
 * Pure. The directory the environment asks the shell to use as Electron's `userData` -- where
 * `recent-projects.json` lives -- or `null` for "leave it where Electron put it". `env` is
 * `process.env`, passed in, like every other input in this file.
 *
 * `HEPH_ELECTRON_USER_DATA` names that directory. It exists for tests and dev runs: the Electron
 * e2e specs give each launch a scratch directory, so a run no longer writes its temp project
 * folders into the recents list the packaged app shows. Only a non-empty ABSOLUTE path counts. An
 * unset or empty variable is no request, and a relative path is refused rather than resolved against
 * whatever the working directory happens to be (in a dev run that is the PROJECT directory, so a
 * relative path would put the profile inside the user's project). The path is returned as given.
 *
 * @param {Record<string, string | undefined>} env
 * @returns {string | null}
 */
export function userDataOverride(env) {
  const value = env["HEPH_ELECTRON_USER_DATA"];
  if (value === undefined || value === "" || !isAbsolute(value)) {
    return null;
  }
  return value;
}

// -----------------------------------------------------------------------------------------------
// chooseProjectDirectory -- the native picker, `dialogFn` injected
// -----------------------------------------------------------------------------------------------

/**
 * @typedef {{ canceled: boolean, filePaths: string[] }} OpenDialogResult
 * @typedef {(options: { properties: string[] }) => Promise<OpenDialogResult>} DialogFn
 */

/**
 * Shows the OS's own folder picker (mac-app.md §5.4: `dialog.showOpenDialog({ properties:
 * ["openDirectory"] })`) via `dialogFn`, injected by the caller (real Electron's
 * `dialog.showOpenDialog` in `main.js`; a fake in `project.test.js`) rather than imported here --
 * this module never touches Electron state. Returns the chosen path UNCHANGED, or `null` on
 * cancel -- deliberately no validation of the path itself: `gui.js`'s `spawnGui` already owns
 * the one cwd guard (spec §2.5), and this function passing a raw, unvalidated path through is
 * what keeps that the ONLY guard rather than a second one that could disagree with it
 * (mac-app-plan.md Task 6 test 5).
 *
 * @param {DialogFn} dialogFn
 * @returns {Promise<string | null>}
 */
export async function chooseProjectDirectory(dialogFn) {
  const result = await dialogFn({ properties: ["openDirectory"] });
  if (!result || result.canceled || !Array.isArray(result.filePaths) || result.filePaths.length === 0) {
    return null;
  }
  return result.filePaths[0] ?? null;
}

// -----------------------------------------------------------------------------------------------
// The in-window project menu (2026-10-04) -- launch flag, request parser, menu entries. All pure.
// -----------------------------------------------------------------------------------------------

/** The suffix `withProjectMenuFlag` appends to a daemon URL's fragment. The page accepts exactly
 * `#k=<64 hex>` or `#k=<64 hex>&project-menu=1` and strips the fragment on first read, so this
 * string is half of a contract the web client's secret reader holds the other half of: change it
 * here and the page stops recognising the flag (and, by design, shows no project button). */
const PROJECT_MENU_FLAG = "&project-menu=1";

/**
 * Pure. The ONE fact the shell tells the page (electron-shell.md §5.2, amendment of 2026-10-04):
 * "a project menu can be requested here." It rides the same URL fragment the credential already
 * rides -- not a query string, not a preload, not a header -- so it is as invisible to the daemon
 * and to every log as the credential is: the fragment is never sent over the wire, and the shell
 * never logs it.
 *
 * Appended ONLY to a URL that matches `gui.js`'s accept pattern exactly -- `http://<host>/#k=<64
 * lowercase hex>`, the line `spawnGui` resolves with. Anything else (a failure document's `data:`
 * URL, a `?k=` regression, a wrong-length key, an `https:` URL, a URL that already carries the
 * flag) comes back UNCHANGED, so a malformed or already-flagged URL is never turned into a
 * different malformed one.
 *
 * @param {string} url
 * @returns {string}
 */
export function withProjectMenuFlag(url) {
  return GUI_URL_PATTERN.test(url) ? `${url}${PROJECT_MENU_FLAG}` : url;
}

/** The scheme and path of the page's one request: `window.open("hephaestus-app:project-menu?x=<X>&y=<Y>")`.
 * `hephaestus-app:` is not registered with Chromium or the OS (no custom-scheme registration, no
 * protocol handler): it is only a string the shell's `setWindowOpenHandler` recognises, so a
 * missed intercept is a dropped `window.open` to a non-http(s) target and nothing else. */
const PROJECT_MENU_PROTOCOL = "hephaestus-app:";
const PROJECT_MENU_PATH = "project-menu";

/** Largest coordinate, in CSS pixels, a request may carry. PROVENANCE: NONE -- a sanity bound, not a
 * measurement: far beyond any real viewport (an 8K display is under 8,000 px wide), small enough that
 * a hostile `x=99999999999999999999` is refused as nonsense instead of being handed to
 * `Menu.popup`. It only positions a menu, so the cost of a wrong bound is a menu in the wrong
 * place, never a wrong action. */
const MAX_POPUP_COORDINATE = 100_000;

/** @param {string | null} raw @returns {number | null} */
function parseCoordinate(raw) {
  if (raw === null || !/^[0-9]+$/.test(raw)) {
    return null;
  }
  const value = Number(raw);
  return value <= MAX_POPUP_COORDINATE ? value : null;
}

/**
 * @typedef {{ x: number, y: number }} ProjectMenuPoint Window-relative CSS pixels, both integers
 *   in `0..=100000`.
 * @typedef {{ point: ProjectMenuPoint | null }} ProjectMenuRequest `point` is `null` when the
 *   request carried no usable position -- the popup then opens at the mouse cursor.
 */

/**
 * Pure. Recognises the page's one request (electron-shell.md §5.2, amendment of 2026-10-04):
 * `hephaestus-app:project-menu?x=<X>&y=<Y>`. Returns `null` for anything that is not that request
 * -- every other scheme, every other path, an unparseable string -- so `navigation.js` can ask
 * this FIRST and fall through to its ordinary `http`/`https`-or-drop rule for everything else.
 * Never throws.
 *
 * The request is only ever a position: when `x` and `y` are both present and are plain decimal
 * integers in `0..=100000` the result is `{ point: { x, y } }`; when either is missing, signed,
 * fractional, in exponent or hex form, or too large, it is `{ point: null }` and the popup falls
 * back to the cursor. The request carries no path, no project name and no choice -- what the menu
 * lists, and what picking an item does, are the shell's own business (`projectMenuEntries`,
 * `main.js`), never the page's.
 *
 * @param {string} url
 * @returns {ProjectMenuRequest | null}
 */
export function parseProjectMenuRequest(url) {
  let parsed;
  try {
    parsed = new URL(url);
  } catch {
    return null;
  }
  if (parsed.protocol !== PROJECT_MENU_PROTOCOL || parsed.pathname !== PROJECT_MENU_PATH) {
    return null;
  }
  const x = parseCoordinate(parsed.searchParams.get("x"));
  const y = parseCoordinate(parsed.searchParams.get("y"));
  if (x === null || y === null) {
    return { point: null };
  }
  return { point: { x, y } };
}

/**
 * @typedef {{ path: string, label: string, current: boolean }} ProjectMenuEntry One row of the
 *   project menu: the project's (realpath'd) directory, the text to show for it, and whether it is
 *   the project the window is showing now.
 */

/**
 * The name a folder is shown by: its basename, or the whole path for a path that has none (`/`).
 *
 * @param {string} path
 * @returns {string}
 */
function folderName(path) {
  return basename(path) || path;
}

/** `dir` with the home directory's prefix shown as `~`, on a path-segment boundary (so
 * `/Users/mellon/x` is NOT under `/Users/me`). An empty or root `home` substitutes nothing -- every
 * path would otherwise start with `~`.
 *
 * @param {string} dir
 * @param {string} homedir
 * @returns {string}
 */
function withHomeAsTilde(dir, homedir) {
  let home = homedir;
  while (home.length > 1 && home.endsWith(sep)) {
    home = home.slice(0, -1);
  }
  if (home === "" || home === sep) {
    return dir;
  }
  if (dir === home) {
    return "~";
  }
  return dir.startsWith(home + sep) ? `~${dir.slice(home.length)}` : dir;
}

/**
 * Pure. What the native project menu lists: the recents list, in its own order (most recent
 * first), minus every entry whose folder no longer exists (`exists` says so -- injected, the same
 * seam `chooseProjectDirectory`'s `dialogFn` uses, so this function never touches the filesystem).
 *
 * Each entry is shown by its folder's basename. When two KEPT entries share a basename, both are
 * shown as `<basename> — <parent directory>`, the parent written with `homedir`'s prefix as `~`,
 * so two projects both called `app` read `app — ~/work` and `app — ~/play` rather than twice
 * `app`. An entry dropped for not existing does not count towards a clash: it is not in the menu to
 * be confused with. `current` is `path === currentPath`; both sides are already realpath'd
 * (`addRecentProject` stores realpaths, `main.js` tracks the current project's realpath), so a plain
 * string comparison is the right one. `currentPath` is `null` while the window shows no project (a
 * failure window).
 *
 * @param {string[]} recents
 * @param {string | null} currentPath
 * @param {(path: string) => boolean} exists
 * @param {string} homedir
 * @returns {ProjectMenuEntry[]}
 */
export function projectMenuEntries(recents, currentPath, exists, homedir) {
  const kept = recents.filter((path) => exists(path));

  /** @type {Map<string, number>} */
  const countByName = new Map();
  for (const path of kept) {
    const name = folderName(path);
    countByName.set(name, (countByName.get(name) ?? 0) + 1);
  }

  return kept.map((path) => {
    const name = folderName(path);
    const clashes = (countByName.get(name) ?? 0) > 1;
    return {
      path,
      label: clashes ? `${name} — ${withHomeAsTilde(dirname(path), homedir)}` : name,
      current: path === currentPath,
    };
  });
}
