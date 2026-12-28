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

import {
  addRecentProject,
  chooseProjectDirectory,
  loadRecents,
  MAX_RECENT_PROJECTS,
  parseProjectMenuRequest,
  projectMenuEntries,
  removeRecentProject,
  saveRecents,
  userDataOverride,
  withProjectMenuFlag,
} from "../src/project.js";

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
    assert.deepEqual(options, {
      title: "Choose a project for Hephaestus",
      message: "Choose a project for Hephaestus",
      buttonLabel: "Choose Project",
      properties: ["openDirectory"],
    });
    return { canceled: false, filePaths: [homeLikePath] };
  };
  const chosen = await chooseProjectDirectory(dialogFn);
  assert.equal(chosen, homeLikePath, "the exact string returned by the dialog, no resolution/validation applied");
});

// -------------------------------------------------------------------------------------------
// The in-window project menu (2026-10-04) -- three pure functions, no filesystem, no Electron.
// -------------------------------------------------------------------------------------------

/** A syntactically valid, obviously fake 64-hex secret, used only to build test INPUT URLs. */
const FAKE_SECRET = "0123456789abcdef".repeat(4);
const DAEMON_URL = `http://127.0.0.1:54321/#k=${FAKE_SECRET}`;

test("withProjectMenuFlag", async (t) => {
  await t.test("a plain daemon URL gets &project-menu=1 appended to its fragment", () => {
    assert.equal(withProjectMenuFlag(DAEMON_URL), `${DAEMON_URL}&project-menu=1`);
  });

  await t.test("the flagged URL keeps its origin and reads back as the fragment the page accepts", () => {
    const flagged = new URL(withProjectMenuFlag(DAEMON_URL));
    assert.equal(flagged.origin, "http://127.0.0.1:54321");
    assert.equal(flagged.hash, `#k=${FAKE_SECRET}&project-menu=1`);
  });

  await t.test("a URL that already carries the flag is unchanged (it is never doubled)", () => {
    const flagged = withProjectMenuFlag(DAEMON_URL);
    assert.equal(withProjectMenuFlag(flagged), flagged);
  });

  const unchanged = [
    { label: "the secret in a query string (?k=)", url: `http://127.0.0.1:54321/?k=${FAKE_SECRET}` },
    { label: "a 63-hex key", url: `http://127.0.0.1:54321/#k=${FAKE_SECRET.slice(1)}` },
    { label: "a 65-hex key", url: `${DAEMON_URL}0` },
    { label: "an uppercase-hex key", url: `http://127.0.0.1:54321/#k=${FAKE_SECRET.toUpperCase()}` },
    { label: "a non-hex key", url: `http://127.0.0.1:54321/#k=${"g".repeat(64)}` },
    { label: "https", url: `https://127.0.0.1:54321/#k=${FAKE_SECRET}` },
    { label: "a file: URL", url: "file:///etc/passwd" },
    { label: "a failure document's data: URL", url: "data:text/html;charset=utf-8,%3Ch1%3Ehi%3C%2Fh1%3E" },
    { label: "a path other than /", url: `http://127.0.0.1:54321/app#k=${FAKE_SECRET}` },
    { label: "a trailing newline", url: `${DAEMON_URL}\n` },
    { label: "no fragment at all", url: "http://127.0.0.1:54321/" },
    { label: "the empty string", url: "" },
  ];
  for (const { label, url } of unchanged) {
    await t.test(`${label} -> returned unchanged`, () => {
      assert.equal(withProjectMenuFlag(url), url);
    });
  }
});

test("parseProjectMenuRequest", async (t) => {
  await t.test("a valid request -> its point", () => {
    assert.deepEqual(parseProjectMenuRequest("hephaestus-app:project-menu?x=12&y=34"), { point: { x: 12, y: 34 } });
  });

  await t.test("the parameters may come in either order", () => {
    assert.deepEqual(parseProjectMenuRequest("hephaestus-app:project-menu?y=34&x=12"), { point: { x: 12, y: 34 } });
  });

  await t.test("0 and the 100000 bound are accepted; one past it is not", () => {
    assert.deepEqual(parseProjectMenuRequest("hephaestus-app:project-menu?x=0&y=0"), { point: { x: 0, y: 0 } });
    assert.deepEqual(parseProjectMenuRequest("hephaestus-app:project-menu?x=100000&y=100000"), {
      point: { x: 100000, y: 100000 },
    });
    assert.deepEqual(parseProjectMenuRequest("hephaestus-app:project-menu?x=100001&y=5"), { point: null });
    assert.deepEqual(parseProjectMenuRequest("hephaestus-app:project-menu?x=5&y=100001"), { point: null });
  });

  // A request that is recognised but carries no usable position still IS the project-menu request
  // (the popup then opens at the cursor) -- `{ point: null }`, never `null`.
  const noPoint = [
    { label: "a missing y", url: "hephaestus-app:project-menu?x=12" },
    { label: "a missing x", url: "hephaestus-app:project-menu?y=34" },
    { label: "no query at all", url: "hephaestus-app:project-menu" },
    { label: "an empty value", url: "hephaestus-app:project-menu?x=&y=34" },
    { label: "a negative number", url: "hephaestus-app:project-menu?x=-1&y=34" },
    { label: "a float", url: "hephaestus-app:project-menu?x=1.5&y=34" },
    { label: "an exponent", url: "hephaestus-app:project-menu?x=1e3&y=34" },
    { label: "a hex number", url: "hephaestus-app:project-menu?x=0x10&y=34" },
    { label: "a leading plus", url: "hephaestus-app:project-menu?x=%2B5&y=34" },
    { label: "embedded whitespace", url: "hephaestus-app:project-menu?x=1%202&y=34" },
    { label: "non-numeric text", url: "hephaestus-app:project-menu?x=abc&y=34" },
    { label: "a huge number", url: "hephaestus-app:project-menu?x=99999999999999999999999999&y=34" },
    { label: "an absurdly long digit string", url: `hephaestus-app:project-menu?x=${"9".repeat(500)}&y=34` },
  ];
  for (const { label, url } of noPoint) {
    await t.test(`${label} -> the request, with no point`, () => {
      assert.deepEqual(parseProjectMenuRequest(url), { point: null });
    });
  }

  const notTheRequest = [
    { label: "another scheme", url: "https://example.com/project-menu?x=1&y=2" },
    { label: "a near-miss scheme", url: "hephaestus:project-menu?x=1&y=2" },
    { label: "another path", url: "hephaestus-app:other?x=1&y=2" },
    { label: "a longer path", url: "hephaestus-app:project-menu/extra?x=1&y=2" },
    { label: "the host form of the same words", url: "hephaestus-app://project-menu?x=1&y=2" },
    { label: "an http URL whose path says project-menu", url: "http://127.0.0.1:54321/project-menu?x=1&y=2" },
    { label: "a file: URL", url: "file:///project-menu?x=1&y=2" },
    { label: "garbage", url: "not a url at all" },
    { label: "the empty string", url: "" },
    { label: "a bare colon-soup string", url: "::::not-a-url::::" },
  ];
  for (const { label, url } of notTheRequest) {
    await t.test(`${label} -> null (not the project-menu request), and never throws`, () => {
      assert.doesNotThrow(() => parseProjectMenuRequest(url));
      assert.equal(parseProjectMenuRequest(url), null);
    });
  }
});

test("projectMenuEntries", async (t) => {
  const HOME = "/Users/me";
  /** @param {string[]} present @returns {(path: string) => boolean} */
  const existing = (present) => (path) => present.includes(path);

  await t.test("lists the recents in their own order, each by its folder name", () => {
    const recents = ["/Users/me/work/alpha", "/srv/beta", "/Users/me/gamma"];
    assert.deepEqual(projectMenuEntries(recents, null, existing(recents), HOME), [
      { path: "/Users/me/work/alpha", label: "alpha", current: false },
      { path: "/srv/beta", label: "beta", current: false },
      { path: "/Users/me/gamma", label: "gamma", current: false },
    ]);
  });

  await t.test("flags exactly the current project", () => {
    const recents = ["/Users/me/work/alpha", "/srv/beta"];
    const entries = projectMenuEntries(recents, "/srv/beta", existing(recents), HOME);
    assert.deepEqual(
      entries.map((e) => [e.label, e.current]),
      [
        ["alpha", false],
        ["beta", true],
      ],
    );
  });

  await t.test("nothing is current when the current project is null or not in the list", () => {
    const recents = ["/Users/me/work/alpha", "/srv/beta"];
    for (const current of [null, "/somewhere/else", "/srv/beta/"]) {
      const entries = projectMenuEntries(recents, current, existing(recents), HOME);
      assert.deepEqual(
        entries.map((e) => e.current),
        [false, false],
        `current = ${JSON.stringify(current)}`,
      );
    }
  });

  await t.test("skips every path that no longer exists", () => {
    const recents = ["/Users/me/work/alpha", "/gone/beta", "/Users/me/gamma"];
    const entries = projectMenuEntries(recents, null, existing(["/Users/me/work/alpha", "/Users/me/gamma"]), HOME);
    assert.deepEqual(
      entries.map((e) => e.path),
      ["/Users/me/work/alpha", "/Users/me/gamma"],
    );
  });

  await t.test("asks `exists` about each recent exactly once, and about nothing else", () => {
    /** @type {string[]} */
    const asked = [];
    const recents = ["/a/one", "/b/two"];
    projectMenuEntries(recents, "/c/three", (path) => (asked.push(path), true), HOME);
    assert.deepEqual(asked, recents);
  });

  await t.test("two entries with the same folder name are both shown with their parent directory", () => {
    const recents = ["/Users/me/work/app", "/Users/me/play/app", "/srv/other"];
    assert.deepEqual(
      projectMenuEntries(recents, "/Users/me/play/app", existing(recents), HOME).map((e) => [e.label, e.current]),
      [
        ["app \u2014 ~/work", false],
        ["app \u2014 ~/play", true],
        ["other", false],
      ],
    );
  });

  await t.test("a parent outside the home directory is written in full; one that IS the home directory is `~`", () => {
    const outside = ["/srv/a/app", "/opt/b/app"];
    assert.deepEqual(
      projectMenuEntries(outside, null, existing(outside), HOME).map((e) => e.label),
      ["app \u2014 /srv/a", "app \u2014 /opt/b"],
    );

    const atHome = ["/Users/me/app", "/srv/app"];
    assert.deepEqual(
      projectMenuEntries(atHome, null, existing(atHome), HOME).map((e) => e.label),
      ["app \u2014 ~", "app \u2014 /srv"],
    );
  });

  await t.test("`~` is substituted on a path-segment boundary: /Users/mellon is not under /Users/me", () => {
    const recents = ["/Users/mellon/app", "/Users/me/app"];
    assert.deepEqual(
      projectMenuEntries(recents, null, existing(recents), HOME).map((e) => e.label),
      ["app \u2014 /Users/mellon", "app \u2014 ~"],
    );
  });

  await t.test("a trailing slash on the home directory, or a root or empty one, does not break the substitution", () => {
    const recents = ["/Users/me/work/app", "/srv/app"];
    const labels = (/** @type {string} */ home) =>
      projectMenuEntries(recents, null, existing(recents), home).map((e) => e.label);
    assert.deepEqual(labels("/Users/me/"), ["app \u2014 ~/work", "app \u2014 /srv"]);
    assert.deepEqual(labels("/"), ["app \u2014 /Users/me/work", "app \u2014 /srv"]);
    assert.deepEqual(labels(""), ["app \u2014 /Users/me/work", "app \u2014 /srv"]);
  });

  await t.test("a clash with a path that does not exist is no clash: only entries that are kept count", () => {
    const recents = ["/Users/me/work/app", "/Users/me/play/app", "/Users/me/other"];
    const entries = projectMenuEntries(recents, null, existing(["/Users/me/work/app", "/Users/me/other"]), HOME);
    assert.deepEqual(
      entries.map((e) => e.label),
      ["app", "other"],
    );
  });

  await t.test("three entries sharing one name are all disambiguated", () => {
    const recents = ["/a/app", "/b/app", "/c/app"];
    assert.deepEqual(
      projectMenuEntries(recents, null, existing(recents), HOME).map((e) => e.label),
      ["app \u2014 /a", "app \u2014 /b", "app \u2014 /c"],
    );
  });

  await t.test("a path with no folder name (the root) is shown as the path itself", () => {
    assert.deepEqual(projectMenuEntries(["/"], null, existing(["/"]), HOME), [{ path: "/", label: "/", current: false }]);
  });

  await t.test("an empty list gives an empty list, and so does a list of paths that are all gone", () => {
    assert.deepEqual(projectMenuEntries([], "/x", existing([]), HOME), []);
    assert.deepEqual(projectMenuEntries(["/gone/a", "/gone/b"], "/x", existing([]), HOME), []);
  });

  await t.test("does not modify the list it is given", () => {
    const recents = ["/Users/me/work/app", "/gone/x", "/Users/me/play/app"];
    const before = [...recents];
    projectMenuEntries(recents, null, existing(["/Users/me/work/app", "/Users/me/play/app"]), HOME);
    assert.deepEqual(recents, before);
  });
});

// -------------------------------------------------------------------------------------------
// removeRecentProject (2026-10-04) -- pure; what a recent project whose folder has vanished is
// dropped with. The paths here are made up on purpose: it must not need them to exist.
// -------------------------------------------------------------------------------------------

test("removeRecentProject", async (t) => {
  await t.test("drops the entry and keeps the rest in their order", () => {
    assert.deepEqual(removeRecentProject(["/a/one", "/gone/two", "/c/three"], "/gone/two"), ["/a/one", "/c/three"]);
  });

  await t.test("drops the first, the last, and the only entry", () => {
    assert.deepEqual(removeRecentProject(["/a/one", "/b/two"], "/a/one"), ["/b/two"]);
    assert.deepEqual(removeRecentProject(["/a/one", "/b/two"], "/b/two"), ["/a/one"]);
    assert.deepEqual(removeRecentProject(["/a/one"], "/a/one"), []);
  });

  await t.test("a path that is not in the list changes nothing, and the result is still a new list", () => {
    const recents = ["/a/one", "/b/two"];
    const result = removeRecentProject(recents, "/c/three");
    assert.deepEqual(result, recents);
    assert.notEqual(result, recents);
  });

  await t.test("an empty list gives an empty list", () => {
    assert.deepEqual(removeRecentProject([], "/a/one"), []);
  });

  await t.test("drops every occurrence of an entry the file lists twice (a hand-edited file)", () => {
    assert.deepEqual(removeRecentProject(["/a/one", "/gone/two", "/b/three", "/gone/two"], "/gone/two"), [
      "/a/one",
      "/b/three",
    ]);
  });

  await t.test("matches the whole path: a parent, a child and a look-alike all stay", () => {
    const recents = ["/a/app", "/a/app/sub", "/a/apple", "/b/app", "/a"];
    assert.deepEqual(removeRecentProject(recents, "/a/app"), ["/a/app/sub", "/a/apple", "/b/app", "/a"]);
  });

  await t.test("does not modify the list it is given", () => {
    const recents = ["/a/one", "/gone/two", "/c/three"];
    const before = [...recents];
    removeRecentProject(recents, "/gone/two");
    assert.deepEqual(recents, before);
  });

  await t.test("saved back, the recents file no longer lists it (the write `switchTo` makes)", () => {
    const userDataPath = makeTempDir("remove-saved");
    try {
      saveRecents(userDataPath, ["/a/one", "/gone/two", "/c/three"]);
      saveRecents(userDataPath, removeRecentProject(loadRecents(userDataPath), "/gone/two"));
      assert.deepEqual(loadRecents(userDataPath), ["/a/one", "/c/three"]);
    } finally {
      removeTree(userDataPath);
    }
  });
});

// -------------------------------------------------------------------------------------------
// userDataOverride (2026-10-04) -- pure; what `HEPH_ELECTRON_USER_DATA` asks `main()` to do.
// -------------------------------------------------------------------------------------------

test("userDataOverride", async (t) => {
  await t.test("unset -> null", () => {
    assert.equal(userDataOverride({}), null);
    assert.equal(userDataOverride({ HEPH_ELECTRON_USER_DATA: undefined }), null);
  });

  await t.test("empty -> null", () => {
    assert.equal(userDataOverride({ HEPH_ELECTRON_USER_DATA: "" }), null);
  });

  await t.test("a relative path -> null, never resolved against the working directory", () => {
    for (const value of ["userdata", "./userdata", "../userdata", "a/b", "~/userdata", " ", " /abs"]) {
      assert.equal(userDataOverride({ HEPH_ELECTRON_USER_DATA: value }), null, JSON.stringify(value));
    }
  });

  await t.test("an absolute path -> that path, exactly as given", () => {
    for (const value of ["/tmp/hephaestus-userdata", "/private/var/folders/xx/T/e2e-userdata-AbC123", "/trailing/slash/", "/"]) {
      assert.equal(userDataOverride({ HEPH_ELECTRON_USER_DATA: value }), value);
    }
  });

  await t.test("a real temp directory's path (what the e2e specs pass) -> that path", () => {
    const dir = makeTempDir("user-data-override");
    try {
      assert.equal(userDataOverride({ HEPH_ELECTRON_USER_DATA: dir }), dir);
    } finally {
      removeTree(dir);
    }
  });

  await t.test("reads HEPH_ELECTRON_USER_DATA and nothing else", () => {
    assert.equal(userDataOverride({ HEPH_STATE_DIR: "/abs/state", HOME: "/Users/me", USER_DATA: "/abs/x" }), null);
  });
});
