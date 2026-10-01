// @ts-check
// Layer-1 tests for `menu.js` (mac-app-plan.md Task 3, coordinator amendment). Pure functions
// only — `menuTemplate`, `slashSequence`, `DROPPED_ITEMS` — no Electron import, no window, no
// network, matching `navigation.test.js`'s own split (`fireSlash`/`fireClickHook`/
// `readMenuState` are the impure half, exercised only against a real Electron
// process — this task's own hand-run smoke, not a `node --test` file).
import assert from "node:assert/strict";
import { test } from "node:test";

import { APPROVAL_DECISION_SELECTORS, DROPPED_ITEMS, menuTemplate, slashSequence } from "../src/menu.js";

/** @param {import("electron").MenuItemConstructorOptions[]} template @param {string} topLabel
 * @returns {import("electron").MenuItemConstructorOptions} */
function findMenu(template, topLabel) {
  const found = template.find((item) => item.label === topLabel);
  if (found === undefined) {
    throw new Error(`no top-level menu labeled "${topLabel}" (had: ${template.map((i) => i.label).join(", ")})`);
  }
  return found;
}

/** @param {import("electron").MenuItemConstructorOptions} menu @param {string} label
 * @returns {import("electron").MenuItemConstructorOptions} */
function findItem(menu, label) {
  const submenu = /** @type {import("electron").MenuItemConstructorOptions[]} */ (menu.submenu);
  const found = submenu.find((item) => item.label === label);
  if (found === undefined) {
    throw new Error(
      `no item labeled "${label}" under "${menu.label}" (had: ${submenu.map((i) => i.label ?? `role:${i.role}`).join(", ")})`,
    );
  }
  return found;
}

const NO_SESSION = { sessionStatus: "none", approval: "none" };
const READY_NO_APPROVAL = { sessionStatus: "ready", approval: "none" };
const READY_WITH_APPROVAL = { sessionStatus: "working", approval: "open" };

// ---------------------------------------------------------------------------------------------
// menuTemplate — shape and enabled flags
// ---------------------------------------------------------------------------------------------

test("menuTemplate", async (t) => {
  await t.test("has exactly the seven top-level menus, in order", () => {
    // mac-app-plan.md Task 6 inserted "Edit" between "File" and "Session" — the standard-role
    // Edit menu that closes Task 3's own recorded gap (Cmd+C/V/A reliability).
    const template = menuTemplate(NO_SESSION);
    assert.deepEqual(
      template.map((m) => m.label),
      ["Hephaestus", "File", "Edit", "Session", "Approve", "View", "Help"],
    );
  });

  await t.test("Session/Help items are disabled when sessionStatus is \"none\"", () => {
    const template = menuTemplate(NO_SESSION);
    const session = findMenu(template, "Session");
    for (const label of ["New Session", "Compact", "Sessions", "Model", "Skills"]) {
      assert.equal(findItem(session, label).enabled, false, `${label} should be disabled`);
    }
    const help = findMenu(template, "Help");
    for (const label of ["Shortcuts", "Status"]) {
      assert.equal(findItem(help, label).enabled, false, `${label} should be disabled`);
    }
  });

  await t.test("Session/Help items are enabled once sessionStatus is not \"none\"", () => {
    const template = menuTemplate(READY_NO_APPROVAL);
    const session = findMenu(template, "Session");
    for (const label of ["New Session", "Compact", "Sessions", "Model", "Skills"]) {
      assert.equal(findItem(session, label).enabled, true, `${label} should be enabled`);
    }
    const help = findMenu(template, "Help");
    for (const label of ["Shortcuts", "Status"]) {
      assert.equal(findItem(help, label).enabled, true, `${label} should be enabled`);
    }
  });

  await t.test("Approve items are disabled while approval is \"none\", regardless of session status", () => {
    for (const state of [NO_SESSION, READY_NO_APPROVAL]) {
      const template = menuTemplate(state);
      const approve = findMenu(template, "Approve");
      for (const label of ["Allow Once", "Allow Always", "Deny"]) {
        assert.equal(findItem(approve, label).enabled, false, `${label} should be disabled`);
      }
    }
  });

  await t.test("Approve items are enabled once approval is not \"none\"", () => {
    const template = menuTemplate(READY_WITH_APPROVAL);
    const approve = findMenu(template, "Approve");
    for (const label of ["Allow Once", "Allow Always", "Deny"]) {
      assert.equal(findItem(approve, label).enabled, true, `${label} should be enabled`);
    }
  });

  await t.test("File > Open Project… and Switch Project… are enabled unconditionally, in every state", () => {
    // mac-app-plan.md Task 6 wired the stub; both items are main-process-only actions with no
    // dependency on `state`, the same reasoning View's `[data-bench-toggle]` item already uses.
    for (const state of [NO_SESSION, READY_NO_APPROVAL, READY_WITH_APPROVAL]) {
      const template = menuTemplate(state);
      const file = findMenu(template, "File");
      assert.equal(findItem(file, "Open Project…").enabled, true);
      assert.equal(findItem(file, "Switch Project…").enabled, true);
    }
  });

  await t.test("File > Open Project… and Switch Project… each call their own action", () => {
    /** @type {string[]} */
    const calls = [];
    const template = menuTemplate(READY_NO_APPROVAL, {
      onOpenProject: () => calls.push("open"),
      onSwitchProject: () => calls.push("switch"),
    });
    const file = findMenu(template, "File");
    /** @type {() => void} */ (findItem(file, "Open Project…").click)();
    /** @type {() => void} */ (findItem(file, "Switch Project…").click)();
    assert.deepEqual(calls, ["open", "switch"]);
  });

  await t.test("Edit menu carries the standard undo/redo/cut/copy/paste/selectAll roles, in order, with no hand-rolled click", () => {
    // mac-app-plan.md Task 6 — closes Task 3's own recorded gap: with no Edit menu at all,
    // macOS has nothing to route Cmd+C/Cmd+V/Cmd+A to in the composer.
    const template = menuTemplate(READY_WITH_APPROVAL);
    const edit = findMenu(template, "Edit");
    const submenu = /** @type {import("electron").MenuItemConstructorOptions[]} */ (edit.submenu);
    const roleItems = submenu.filter((item) => item.role !== undefined);
    assert.deepEqual(
      roleItems.map((i) => i.role),
      ["undo", "redo", "cut", "copy", "paste", "selectAll"],
    );
    for (const item of roleItems) {
      assert.equal(item.click, undefined, `role item "${item.role}" should not also carry a click`);
    }
  });

  await t.test("View > Toggle Bench stays enabled regardless of state (the hook always exists)", () => {
    for (const state of [NO_SESSION, READY_NO_APPROVAL, READY_WITH_APPROVAL]) {
      const template = menuTemplate(state);
      const view = findMenu(template, "View");
      const item = findItem(view, "Toggle Bench");
      assert.notEqual(item.enabled, false);
    }
  });

  await t.test("every File/View/App item with a `role` uses Electron's own role string, not a hand-rolled click", () => {
    const template = menuTemplate(READY_WITH_APPROVAL);
    const view = findMenu(template, "View");
    const submenu = /** @type {import("electron").MenuItemConstructorOptions[]} */ (view.submenu);
    const roleItems = submenu.filter((item) => item.role !== undefined);
    assert.deepEqual(
      roleItems.map((i) => i.role),
      ["reload", "zoomIn", "zoomOut", "resetZoom", "togglefullscreen"],
    );
    for (const item of roleItems) {
      assert.equal(item.click, undefined, `role item "${item.role}" should not also carry a click`);
    }
    const app = findMenu(template, "Hephaestus");
    const quit = findItem(app, "Quit Hephaestus");
    assert.equal(quit.role, "quit");
    assert.equal(quit.click, undefined);
  });

  await t.test("accelerators match the coordinator's own four, and nothing else carries one", () => {
    const template = menuTemplate(READY_WITH_APPROVAL);
    const session = findMenu(template, "Session");
    assert.equal(findItem(session, "New Session").accelerator, "CmdOrCtrl+N");
    assert.equal(findItem(session, "Compact").accelerator, "CmdOrCtrl+Shift+K");
    assert.equal(findItem(session, "Sessions").accelerator, undefined);
    assert.equal(findItem(session, "Model").accelerator, undefined);
    assert.equal(findItem(session, "Skills").accelerator, undefined);

    const view = findMenu(template, "View");
    assert.equal(findItem(view, "Toggle Bench").accelerator, "CmdOrCtrl+B");

    const help = findMenu(template, "Help");
    assert.equal(findItem(help, "Shortcuts").accelerator, "CmdOrCtrl+/");
    assert.equal(findItem(help, "Status").accelerator, undefined);

    const approve = findMenu(template, "Approve");
    for (const label of ["Allow Once", "Allow Always", "Deny"]) {
      assert.equal(findItem(approve, label).accelerator, undefined, `${label} must carry no accelerator`);
    }
  });

  await t.test("Help's click calls onSlash, never opens a second window directly", () => {
    /** @type {string[]} */
    const slashCalls = [];
    const template = menuTemplate(READY_NO_APPROVAL, { onSlash: (verb) => slashCalls.push(verb) });
    const help = findMenu(template, "Help");
    const shortcuts = findItem(help, "Shortcuts");
    const status = findItem(help, "Status");
    assert.equal(typeof shortcuts.click, "function");
    /** @type {() => void} */ (shortcuts.click)();
    /** @type {() => void} */ (status.click)();
    assert.deepEqual(slashCalls, ["/help", "/status"]);
  });

  await t.test("Session clicks each call onSlash with the right verb", () => {
    /** @type {string[]} */
    const calls = [];
    const template = menuTemplate(READY_NO_APPROVAL, { onSlash: (verb) => calls.push(verb) });
    const session = findMenu(template, "Session");
    for (const label of ["New Session", "Compact", "Sessions", "Model", "Skills"]) {
      /** @type {() => void} */ (findItem(session, label).click)();
    }
    assert.deepEqual(calls, ["/new", "/compact", "/sessions", "/model", "/skills"]);
  });

  await t.test("Approve clicks each call onClickHook with that decision's own [data-approval-decision] selector (2026-10-01, review B)", () => {
    /** @type {string[]} */
    const hooks = [];
    /** @type {string[]} */
    const slashes = [];
    const template = menuTemplate(READY_WITH_APPROVAL, {
      onClickHook: (selector) => hooks.push(selector),
      onSlash: (verb) => slashes.push(verb),
    });
    const approve = findMenu(template, "Approve");
    /** @type {() => void} */ (findItem(approve, "Allow Once").click)();
    /** @type {() => void} */ (findItem(approve, "Allow Always").click)();
    /** @type {() => void} */ (findItem(approve, "Deny").click)();
    assert.deepEqual(hooks, [
      '[data-approval-decision="allow_once"]',
      '[data-approval-decision="allow_always"]',
      '[data-approval-decision="deny"]',
    ]);
    // ...and nothing typed: the menu has no key-sending action left (`MenuActions.onApprovalKey` and
    // `fireApprovalKey` were deleted 2026-10-01). A key does nothing while a text field has focus,
    // and is refused for the first second after the card appears; a click is neither.
    assert.deepEqual(slashes, []);
  });

  await t.test("the Approve selectors are exactly the web client's three hooks, one per decision, in menu order", () => {
    assert.deepEqual(APPROVAL_DECISION_SELECTORS, {
      allowOnce: '[data-approval-decision="allow_once"]',
      allowAlways: '[data-approval-decision="allow_always"]',
      deny: '[data-approval-decision="deny"]',
    });
    const template = menuTemplate(READY_WITH_APPROVAL);
    const approve = findMenu(template, "Approve");
    const submenu = /** @type {import("electron").MenuItemConstructorOptions[]} */ (approve.submenu);
    assert.deepEqual(
      submenu.map((item) => item.label),
      ["Allow Once", "Allow Always", "Deny"],
    );
  });

  await t.test("an Approve click with no onClickHook supplied is a safe no-op, not a throw -- and types nothing", () => {
    const template = menuTemplate(READY_WITH_APPROVAL, { onSlash: () => assert.fail("a slash verb was typed") });
    const approve = findMenu(template, "Approve");
    for (const label of ["Allow Once", "Allow Always", "Deny"]) {
      assert.doesNotThrow(() => /** @type {() => void} */ (findItem(approve, label).click)(), label);
    }
  });

  await t.test("View > Toggle Bench click calls onClickHook with the exact data-* selector", () => {
    /** @type {string[]} */
    const calls = [];
    const template = menuTemplate(READY_WITH_APPROVAL, { onClickHook: (sel) => calls.push(sel) });
    const view = findMenu(template, "View");
    /** @type {() => void} */ (findItem(view, "Toggle Bench").click)();
    assert.deepEqual(calls, ["[data-bench-toggle]"]);
  });

  await t.test("no actions supplied at all -> every click is a safe no-op", () => {
    const template = menuTemplate(READY_WITH_APPROVAL);
    const session = findMenu(template, "Session");
    assert.doesNotThrow(() => /** @type {() => void} */ (findItem(session, "New Session").click)());
    const approve = findMenu(template, "Approve");
    assert.doesNotThrow(() => /** @type {() => void} */ (findItem(approve, "Allow Once").click)());
    const app = findMenu(template, "Hephaestus");
    assert.doesNotThrow(() => /** @type {() => void} */ (findItem(app, "About Hephaestus").click)());
  });
});

// ---------------------------------------------------------------------------------------------
// slashSequence — pure
// ---------------------------------------------------------------------------------------------

test("slashSequence", async (t) => {
  await t.test('"/new" -> one char event per character, then a matching Return keyDown/keyUp', () => {
    const events = slashSequence("/new");
    assert.deepEqual(events, [
      { type: "char", keyCode: "/", modifiers: [] },
      { type: "char", keyCode: "n", modifiers: [] },
      { type: "char", keyCode: "e", modifiers: [] },
      { type: "char", keyCode: "w", modifiers: [] },
      { type: "keyDown", keyCode: "Return", modifiers: [] },
      { type: "keyUp", keyCode: "Return", modifiers: [] },
    ]);
  });

  const verbs = ["/new", "/compact", "/help", "/status", "/sessions", "/model", "/skills"];

  for (const verb of verbs) {
    await t.test(`"${verb}" -> ${verb.length} char events + Return keyDown/keyUp`, () => {
      const events = slashSequence(verb);
      assert.equal(events.length, verb.length + 2);
      assert.deepEqual(
        events.slice(0, verb.length).map((e) => e.type),
        Array(verb.length).fill("char"),
      );
      assert.deepEqual(
        events.slice(0, verb.length).map((e) => e.keyCode),
        Array.from(verb),
      );
      assert.deepEqual(events.at(-2), { type: "keyDown", keyCode: "Return", modifiers: [] });
      assert.deepEqual(events.at(-1), { type: "keyUp", keyCode: "Return", modifiers: [] });
    });
  }
});

// ---------------------------------------------------------------------------------------------
// DROPPED_ITEMS — exported as data
// ---------------------------------------------------------------------------------------------

test("DROPPED_ITEMS", async (t) => {
  await t.test("names Settings, with a reason, and nothing else", () => {
    assert.equal(DROPPED_ITEMS.length, 1);
    assert.equal(DROPPED_ITEMS[0]?.label, "Settings");
    assert.match(DROPPED_ITEMS[0]?.reason ?? "", /data-\*/);
  });

  await t.test("Settings never appears as a clickable item anywhere in the real template", () => {
    const template = menuTemplate(READY_WITH_APPROVAL);
    const app = findMenu(template, "Hephaestus");
    const submenu = /** @type {import("electron").MenuItemConstructorOptions[]} */ (app.submenu);
    assert.equal(
      submenu.find((item) => item.label === "Settings"),
      undefined,
    );
  });
});
