// @ts-check
// Layer-1 tests for `project.js` (mac-app-plan.md Task 6). All pure or filesystem-only -- no
// Electron, no window, no real `dialog` -- mirroring `gui.test.js`'s own split of pure/fs-only
// tests (1-3 here) from anything that needs a real process (none here; `chooseProjectDirectory`
// takes `dialogFn` injected, so even the "picker" tests below need no Electron).
import assert from "node:assert/strict";
import { existsSync, mkdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { test } from "node:test";

import { addRecentProject, chooseProjectDirectory, loadRecents, MAX_RECENT_PROJECTS, saveRecents } from "../src/project.js";

let counter = 0;

/** Collision-free temp path -- the process id, the wall clock (nanosecond-resolution), and a
 * per-process counter, mirroring `gui.test.js`'s own `uniqueTempPath` (duplicated, not shared --
 * this file is `electron/tests/`, `gui.test.js`'s helper is module-local, not exported).
 *
 * @param {string} label
 * @returns {string}
 */
function uniqueTempPath(label) {
  const n = counter++;
  const nowNs = process.hrtime.bigint();
  return join(tmpdir(), `hephaestus-electron-project-test-${label}-${process.pid}-${nowNs}-${n}`);
}

/** Creates a fresh, empty temp directory and returns its REALPATH -- macOS symlinks `/tmp` to
 * `/private/tmp`, so a raw (un-canonicalized) path would silently mismatch `addRecentProject`'s
 * own realpath comparison, the same reason `gui.test.js`'s helper of the same shape realpaths.
 *
 * @param {string} label
 * @returns {string}
 */
function makeTempDir(label) {
  const path = uniqueTempPath(label);
  mkdirSync(path, { recursive: true });
  return realpathSync(path);
}

/** @param {string} path @returns {void} */
function removeTree(path) {
  rmSync(path, { recursive: true, force: true, maxRetries: 3 });
}

// -------------------------------------------------------------------------------------------
// Test 1 -- loadRecents/saveRecents round-trip; a missing file loads as an empty list.
// -------------------------------------------------------------------------------------------

test("loadRecents/saveRecents round-trip; a missing file loads as an empty list, not an error", () => {
  const userDataPath = makeTempDir("round-trip");
  try {
    assert.deepEqual(loadRecents(userDataPath), []);

    const projectA = makeTempDir("project-a");
    const projectB = makeTempDir("project-b");
    saveRecents(userDataPath, [projectA, projectB]);
    assert.deepEqual(loadRecents(userDataPath), [projectA, projectB]);

    // A userDataPath that does not exist AT ALL (not even created yet) -- the true first-run
    // case, `app.getPath("userData")` before Electron has ever written to it.
    const neverCreated = uniqueTempPath("never-created");
    assert.equal(existsSync(neverCreated), false);
    assert.deepEqual(loadRecents(neverCreated), []);
  } finally {
    removeTree(userDataPath);
  }
});

test("loadRecents degrades to an empty list on corrupt JSON, rather than throwing", () => {
  const userDataPath = makeTempDir("corrupt");
  try {
    mkdirSync(userDataPath, { recursive: true });
    const path = join(userDataPath, "recent-projects.json");
    writeFileSync(path, "not json{{{", "utf8");
    assert.deepEqual(loadRecents(userDataPath), []);
  } finally {
    removeTree(userDataPath);
  }
});

// -------------------------------------------------------------------------------------------
// Test 2 -- adding a path already present (by realpath) moves it to the front, not a duplicate.
// -------------------------------------------------------------------------------------------

test("addRecentProject dedupes by realpath, moving the existing entry to the front", () => {
  const projectA = makeTempDir("dedupe-a");
  const projectB = makeTempDir("dedupe-b");
  try {
    const afterA = addRecentProject([], projectA);
    assert.deepEqual(afterA, [projectA]);

    const afterB = addRecentProject(afterA, projectB);
    assert.deepEqual(afterB, [projectB, projectA]);

    // Re-adding A (already present) must move it to the front, not duplicate it.
    const afterAAgain = addRecentProject(afterB, projectA);
    assert.deepEqual(afterAAgain, [projectA, projectB]);
  } finally {
    removeTree(projectA);
    removeTree(projectB);
  }
});

test("addRecentProject dedupes a path reached via a symlink against its realpath target", () => {
  const target = makeTempDir("symlink-target");
  const linkPath = uniqueTempPath("symlink-link");
  try {
    symlinkSync(target, linkPath, "dir");

    // First add via the symlink path.
    const afterLink = addRecentProject([], linkPath);
    assert.deepEqual(afterLink, [target], "the stored entry is the realpath, not the symlink itself");

    // Adding the realpath target directly must dedupe against the symlink-derived entry above,
    // not add a second entry -- this is the "path reached two different ways" case mac-app.md
    // §5.4 names explicitly.
    const afterTarget = addRecentProject(afterLink, target);
    assert.deepEqual(afterTarget, [target]);
  } finally {
    rmSync(linkPath, { force: true });
    removeTree(target);
  }
});

// -------------------------------------------------------------------------------------------
// Test 3 -- the list caps at N (MAX_RECENT_PROJECTS), the spec's own PROVENANCE: NONE placeholder.
// -------------------------------------------------------------------------------------------

test(`addRecentProject caps the list at MAX_RECENT_PROJECTS (${MAX_RECENT_PROJECTS}), keeping the most recent`, () => {
  assert.equal(MAX_RECENT_PROJECTS, 10, "this task's own recorded, unmeasured pick (mac-app.md §5.4, PROVENANCE: NONE)");

  const dirs = [];
  try {
    let list = /** @type {string[]} */ ([]);
    for (let i = 0; i < MAX_RECENT_PROJECTS + 3; i++) {
      const dir = makeTempDir(`cap-${i}`);
      dirs.push(dir);
      list = addRecentProject(list, dir);
    }
    assert.equal(list.length, MAX_RECENT_PROJECTS);
    // Most-recent-first: the last three added are at the front; the first three added fell off.
    assert.deepEqual(list.slice(0, 3), [dirs[12], dirs[11], dirs[10]]);
    for (const droppedEarly of dirs.slice(0, 3)) {
      assert.equal(list.includes(droppedEarly), false);
    }
  } finally {
    for (const dir of dirs) {
      removeTree(dir);
    }
  }
});

// -------------------------------------------------------------------------------------------
// Test 4 -- chooseProjectDirectory with a canceled dialog -> null, no crash, no partial write.
// -------------------------------------------------------------------------------------------

test("chooseProjectDirectory returns null on a canceled dialog, without touching recents", async () => {
  /** @type {import("../src/project.js").DialogFn} */
  const canceledDialog = async () => ({ canceled: true, filePaths: [] });
  const chosen = await chooseProjectDirectory(canceledDialog);
  assert.equal(chosen, null);
});

test("chooseProjectDirectory returns null on an empty filePaths array even if canceled is false", async () => {
  /** @type {import("../src/project.js").DialogFn} */
  const emptyDialog = async () => ({ canceled: false, filePaths: [] });
  const chosen = await chooseProjectDirectory(emptyDialog);
  assert.equal(chosen, null);
});

// -------------------------------------------------------------------------------------------
// Test 5 -- chooseProjectDirectory passes a chosen path through UNVALIDATED (one guard, not two).
// -------------------------------------------------------------------------------------------

test("chooseProjectDirectory passes the raw chosen path through unchanged, even one the cwd guard would refuse", async () => {
  // A path `spawnGui`'s own guard (gui.js's `checkCwdGuard`) would refuse downstream (e.g. the
  // user's home directory, or `/`) -- this function is NOT the place that catches that; there is
  // exactly one guard, in `gui.js`, and this function must not pre-validate and silently
  // disagree with it.
  const homeLikePath = resolve("/definitely/not/validated/by/this/function");
  /** @type {import("../src/project.js").DialogFn} */
  const dialogFn = async (options) => {
    assert.deepEqual(options, { properties: ["openDirectory"] });
    return { canceled: false, filePaths: [homeLikePath] };
  };
  const chosen = await chooseProjectDirectory(dialogFn);
  assert.equal(chosen, homeLikePath, "the exact string returned by the dialog, no resolution/validation applied");
});
