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
import { existsSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { dirname, join as joinPath } from "node:path";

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
