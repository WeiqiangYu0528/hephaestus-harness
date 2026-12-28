// @ts-check
// The native menu (mac-app-plan.md Task 3; mac-app.md §3 AS AMENDED by the coordinator's
// 2026-09-03 amendment below). Every export here is pure or takes an already-open
// `BrowserWindow`/`webContents` as a plain parameter — exactly `navigation.js`'s own split
// between `classifyNavigation`/`isOpenableExternally` (pure, tested by plain `node --test`) and
// `wire` (impure, exercised only against a real Electron process). No `import "electron"` at
// module scope anywhere in this file, for the identical reason `navigation.js`'s header names:
// this module is loaded by `menu.test.js` under plain `node --test`, never inside real Electron,
// and a top-level `import { Menu } from "electron"` would fail Node's own ESM export check
// before a single test ran (`electron` on disk, outside Electron's own loader, is a small
// launcher whose default export is a path string). `menuTemplate`'s `click` callbacks are
// therefore plain functions the CALLER (`main.js`, which does run inside real Electron) supplies
// as `actions` — this module never touches `Menu`/`app`/`BrowserWindow` as constructors, only as
// JSDoc types (erased at compile time, not a runtime import).
//
// ===========================================================================================
// AMENDMENT (Task 3, 2026-09-03) — recorded here, in scratchpad/mac-app/mac-app.md §3, in
// scratchpad/mac-app/ASSUMPTIONS.md item 2, and in scratchpad/mac-app/AMENDMENT-task3.md for the
// docs-landing agent to fold into docs/ if that copy already happened.
// ===========================================================================================
//
// Task 2's own inventory (scratchpad/mac-app/shortcuts.md) found that `web/src/`'s ENTIRE
// keyboard surface is four listeners — the composer, the approval takeover, the model popover,
// and the app-level overlay-panel Escape — and that NONE of mac-app.md §3.2's illustrative
// Session/View items (New Session, Compact, Sessions, Model, Skills, Toggle Bench, Toggle Theme)
// has an existing keyboard binding anywhere in `web/src/`. Taken literally, mac-app.md §3.1's
// original ruling ("wired via `sendInputEvent`, never `executeJavaScript`") would leave the
// Session and View columns of its own §3.2 sketch EMPTY — there is nothing for `sendInputEvent`
// alone to simulate for "New Session" or "Toggle Bench", because no such key exists to imitate.
//
// The coordinator's amendment closes that gap by widening the mechanism, not by inventing a
// keybinding (Constraint 19 stays intact — no `web/src/` shortcut is invented or pretended to
// exist): the shell drives the page through exactly TWO channels and nothing else.
//
//   (1) The composer's own SLASH COMMANDS, by focusing the composer textarea via
//       `webContents.executeJavaScript` on its EXISTING accessible role/name — a bare
//       `<textarea aria-label="message" ...>` (`web/src/ui/Composer.tsx`), implicit ARIA
//       role `textbox`, name "message"; nothing is added to the page to make it findable — then
//       `webContents.sendInputEvent` `char` events for each character of the verb (`/new`,
//       `/compact`, `/help`, `/status`, `/sessions`, `/model`, `/skills`) followed by a matching
//       keyDown/keyUp Enter pair. This is the SAME path Playwright's `type` + `press` use, and
//       commit 8bda748 (skills.md §10.2's `decideEnterAction` fix) is what guarantees a fully
//       typed slash line plus Enter always SUBMITS what was typed rather than being swallowed by
//       the `/` menu's own pick-on-Enter behavior — see `slashSequence` below.
//   (2) CLICK-THROUGH on the page's own existing `data-*` hooks, via `executeJavaScript`, for
//       View items (`[data-bench-toggle]`) — and, since 2026-10-01 (adversarial review B), for the
//       Approve items too: each clicks its own button, `[data-approval-decision="allow_once"]`,
//       `"allow_always"` or `"deny"` (`web/src/ui/ApprovalTakeover.tsx`). They used to send the
//       `a`/`Shift+A`/`d` keys `shortcuts.md`'s inventory found real, via `sendInputEvent`, on the
//       theory that the takeover's `document`-level capture listener has no focus prerequisite
//       (`shortcuts.md` §3). That stopped being true twice over: the takeover now ignores a key
//       aimed at a text field (`isEditableTarget`), so with the sidebar's search box or any other
//       field focused the three items did nothing, and its single-key shortcuts are DISARMED until
//       the keyboard has been quiet for a second (`KEY_ARM_DELAY_MS`), so a menu choice made right
//       after the card appeared would have been refused as a stray keystroke. A click has neither
//       problem and none of the ambiguity: a menu choice is deliberate, so it bypasses the arming
//       by design, and the hook names the decision itself instead of a key.
//
// No preload, no `contextBridge`, no IPC, no new protocol method, no `web/src/` change — Global
// Constraint 1 and Constraint 17 stay intact in the sense that matter most: NOTHING is added to
// the page. But Constraint 17's letter ("never `executeJavaScript`... with side effect on the
// page") and mac-app.md §3.1's letter ("never `executeJavaScript`" for the TRIGGER mechanism) are
// both narrowly amended: `.focus()` and `.click()` on an element found by the page's OWN existing
// selector are side effects a real mouse/keyboard already produces, not a new capability handed
// to the page — no global is set, no listener is installed, no value crosses INTO the renderer's
// own JavaScript state (the one-way "read a value back out" shape Constraint 17 is really
// protecting stays true: these calls report only `true`/`false`, "did I find the element").
// F4 (mac-app.md §0 — `sendInputEvent`'s synthetic keydown may not reach React) is narrowed by
// this amendment rather than eliminated: it could still fire for the `a`/`Shift+A`/`d` approval
// keys, which `packaged.spec.ts`/this task's own hand-run smoke had to prove against the BUILT
// app, not assume from source (`shortcuts.md` §5's own warning). Since 2026-10-01 the Approve
// items no longer send keys at all (channel 2, above), and the one place this file still drives
// the page with `sendInputEvent` is the slash-command typing of channel 1.
//
// A menu item whose action has neither an existing slash verb nor an existing `data-*` hook is
// DROPPED, not invented — see {@link DROPPED_ITEMS}.
//
// The seven slash verbs this file drives (`/new`, `/compact`, `/help`, `/status`, `/sessions`,
// `/model`, `/skills`) are not re-imported from `web/src/runtime/commands.ts`'s own
// `BUILTIN_SLASH_VERBS` — Constraint 5 forbids `electron/src/` importing from `web/` in either
// direction, so this file names its seven verbs directly, literal strings, verified by hand
// against `commands.ts`'s own table (this task's own report) rather than a shared import.

// mac-app-plan.md Task 7 (2026-09-04): the local `MENU_STATE_POLL_MS`/`setInterval` this
// constant's own retired comment predicted Task 7 would formalize is now GONE from here —
// `badge.js`'s `pollLoop` is the one sanctioned timer in the app (the coordinator's brief:
// "there must be exactly one setInterval in the app"), and `main.js`'s
// `startLiveWindowPolling` drives THIS file's own `readMenuState` from that single tick instead
// of a second, separate interval. `readMenuState` itself is unchanged below — still a plain
// read-only `executeJavaScript` call, just called by a different clock now.

// ---------------------------------------------------------------------------------------------
// slashSequence — pure
// ---------------------------------------------------------------------------------------------

/** Electron's own modifier vocabulary (`InputEvent.modifiers`) — reused here rather than
 * widened to `string[]`, so a typo'd modifier is a type error at THIS file's own boundary
 * instead of surfacing only inside real Electron. */
/** @typedef {NonNullable<import("electron").InputEvent["modifiers"]>} InputModifiers */

/**
 * @typedef {{
 *   type: "char" | "keyDown" | "keyUp",
 *   keyCode: string,
 *   modifiers: InputModifiers,
 * }} SendInputEventPayload
 */

/**
 * Pure. The exact `webContents.sendInputEvent` payload sequence for typing `verb` into an
 * already-focused composer and submitting it: one `"char"` event per character (Electron's own
 * `KeyboardInputEvent.keyCode` doc — "the character that will be sent" — is exactly the typed
 * character itself for a `char` event, the same field `MenuItem.accelerator` uses for a
 * `keyDown`/`keyUp`'s named key), followed by a matching `keyDown`/`keyUp` `"Return"` pair
 * (`shortcuts.md` §4's own cited vocabulary — Electron's Accelerator key-code table spells Enter
 * as `"Return"`). Focusing the composer first is `fireSlash`'s job, NOT this function's — this
 * function returns only the typing/submit half, so it stays a pure function of `verb` alone and
 * is testable with no Electron and no DOM.
 *
 * @param {string} verb one of `/new`, `/compact`, `/help`, `/status`, `/sessions`, `/model`,
 *   `/skills` — but this function does not validate membership; it types whatever it is given
 *   (the caller, {@link menuTemplate}, only ever calls it with one of the seven).
 * @returns {SendInputEventPayload[]}
 */
export function slashSequence(verb) {
  /** @type {SendInputEventPayload[]} */
  const events = [];
  for (const ch of verb) {
    events.push({ type: "char", keyCode: ch, modifiers: [] });
  }
  events.push({ type: "keyDown", keyCode: "Return", modifiers: [] });
  events.push({ type: "keyUp", keyCode: "Return", modifiers: [] });
  return events;
}

// ---------------------------------------------------------------------------------------------
// menuTemplate — pure
// ---------------------------------------------------------------------------------------------

/**
 * @typedef {{
 *   sessionStatus: string,
 *   approval: string,
 *   recentProjects?: import("./project.js").ProjectMenuEntry[],
 * }} MenuState
 *
 * `recentProjects` (2026-10-04) is File > Open Recent's content: `projectMenuEntries`' output,
 * computed by `main.js` and cached there -- unlike the two page-derived fields above it does not
 * come from the poll. Absent means none (`[]`), so a caller that knows nothing about recents
 * still gets a valid menu.
 */

/**
 * @typedef {{
 *   onCheckPage?: () => void,
 *   onAbout?: () => void,
 *   onOpenProject?: () => void,
 *   onOpenRecent?: (path: string) => void,
 *   onSwitchProject?: () => void,
 *   onSlash?: (verb: string) => void,
 *   onClickHook?: (selector: string) => void,
 * }} MenuActions
 *
 * There is no key-sending action: since 2026-10-01 the Approve items call `onClickHook` with a
 * `[data-approval-decision="…"]` selector (`APPROVAL_DECISION_SELECTORS`), and the old
 * `onApprovalKey` member and `fireApprovalKey` sender are deleted.
 */

/** @param {() => void} [fn] @returns {() => void} */
function orNoop(fn) {
  return fn ?? (() => {});
}

/**
 * The click-through selector of each Approve item: the page's own `data-approval-decision` hook on
 * the takeover's three buttons (`web/src/ui/ApprovalTakeover.tsx`'s `DecisionRow`), whose value is
 * the wire's `ApprovalDecision` string. Literal strings, like every other selector in this file,
 * for the reason the slash verbs above are: Constraint 5 forbids importing from `web/`. Exactly one
 * element matches each while an approval is pending, and none otherwise — which is also why
 * `fireClickHook`'s "no such element" `false` is the right answer to a click that raced the card
 * going away.
 *
 * PROVENANCE: NONE — hook names dictated by the web client (`DecisionRow`), not chosen here; the
 * web side's `ApprovalTakeover.test.ts` pins them from its end.
 */
export const APPROVAL_DECISION_SELECTORS = {
  allowOnce: '[data-approval-decision="allow_once"]',
  allowAlways: '[data-approval-decision="allow_always"]',
  deny: '[data-approval-decision="deny"]',
};

/**
 * Pure. One menu item per recent project, in the order given -- the rows of File > Open Recent AND
 * of the in-window project popup (`main.js`), built here once so the two cannot drift. Choosing an
 * item calls `onOpen(path)`. The CURRENT project is a checked checkbox whose click does nothing
 * but put its check back: the check is the answer to "which project is this window showing?", and
 * choosing the project you are already in is not an action (`main.js`'s `switchTo` would only focus
 * the window anyway). Electron flips a checkbox's `checked` BEFORE it calls `click`, so a handler
 * that did nothing would leave the row unchecked until the menu was next rebuilt -- File > Open
 * Recent's on the next poll tick, the popup's the next time it opens -- hence `item.checked = true`.
 *
 * @param {import("./project.js").ProjectMenuEntry[]} entries
 * @param {(path: string) => void} onOpen
 * @returns {import("electron").MenuItemConstructorOptions[]}
 */
export function recentProjectItems(entries, onOpen) {
  return entries.map((entry) =>
    entry.current
      ? {
          label: entry.label,
          type: "checkbox",
          checked: true,
          click: (item) => {
            item.checked = true;
          },
        }
      : { label: entry.label, click: () => onOpen(entry.path) },
  );
}

/**
 * Pure. Builds Electron's `MenuItemConstructorOptions[]` shape WITHOUT touching any Electron
 * state — every `click` below is a thin closure over one of `actions`' own callbacks, which the
 * caller (`main.js`, running inside real Electron) supplies; this function itself never calls
 * `Menu.buildFromTemplate` or reaches into a `BrowserWindow`. `state.sessionStatus` is
 * `[data-session-status]`'s current value (`"none"` when the composer is not mounted/focusable —
 * see `App.tsx`'s own `dataAttributesFor`, which writes `"none"` whenever `entry.kind !==
 * "ready"`), and `state.approval` is `[data-approval]`'s current value (`"open"` | `"none"`,
 * `App.tsx`'s own `dataAttributesFor`). Both are read by `readMenuState` below and refreshed on
 * `main.js`'s poll tick, per the coordinator's brief ("the item is disabled via the menu's
 * `enabled` flag computed at build time from a read-only poll").
 *
 * The Draft menus shape below is the coordinator's own, verbatim — App / File / Session /
 * Approve / View / Help. See this file's header AMENDMENT block for the two-channel mechanism
 * and {@link DROPPED_ITEMS} for what has neither channel and is left out.
 *
 * mac-app-plan.md Task 6 (2026-09-03) adds two things that were not part of that original draft:
 * `File`'s stub `Open Project…` is now wired (plus a new `Switch Project…` sibling — same
 * handler, mac-app.md §5.4), and a standalone `Edit` menu (App / File / **Edit** / Session /
 * Approve / View / Help) closes the gap Task 3's own report carried forward — with no Edit menu
 * at all, macOS has no `role`-bearing menu item to route Cmd+C/Cmd+V/Cmd+A through to the
 * composer's native text-editing commands.
 *
 * 2026-10-04 (the in-window project switcher, mac-app.md §5.4) completes `File`: `Open Project…`
 * gains Cmd+O, and the `Open Recent` submenu mac-app.md §3.2 sketched and §5.4 specified, but
 * nothing built until now, sits between it and `Switch Project…` -- built from
 * `state.recentProjects` by {@link recentProjectItems}, with one disabled `No Recent Projects`
 * row when there is nothing to list. `Switch Project…` keeps its label and stays an alias of
 * `Open Project…`: both ask for the folder picker, and neither closes anything until a folder is
 * chosen (`main.js`'s `openFromPicker`).
 *
 * ACCELERATORS — the first four PROVENANCE: coordinator's choice, no peer precedent.
 * `shortcuts.md`'s own headline finding is that none of New/Compact/Sessions/Model/Skills/Toggle-
 * Bench/Toggle-Theme has an existing `web/src/` keybinding to copy (Constraint 19's usual
 * source), so these four are NATIVE MENU accelerators the coordinator assigned directly — a
 * different thing from a `sendInputEvent`-simulated web-client shortcut (which Constraint 19
 * forbids inventing): a native accelerator merely opens this Electron menu's own item, which then
 * drives the page via channel (1) or (2) above exactly as a mouse click on the same menu item
 * would. Approve's three items and Session's Sessions/Model/Skills/Help's Status deliberately
 * carry NO accelerator — the first because a bare, unmodified `"A"`/`"D"` Accelerator is not a
 * real Electron affordance (Accelerators are conventionally chord-only) and would be genuinely
 * surprising as a global hotkey; the rest because the coordinator's brief names exactly those
 * four and no more. The fifth, `Open Project…`'s Cmd+O (2026-10-04), has a precedent: it is
 * what "Open…" means in every macOS app, and the web client binds nothing to it.
 *
 * @param {MenuState} state
 * @param {MenuActions} [actions]
 * @returns {import("electron").MenuItemConstructorOptions[]}
 */
export function menuTemplate(state, actions = {}) {
  const composerReady = state.sessionStatus !== "none";
  const approvalOpen = state.approval !== "none";

  const onAbout = orNoop(actions.onAbout);
  const onOpenProject = orNoop(actions.onOpenProject);
  const onSwitchProject = orNoop(actions.onSwitchProject);
  const onOpenRecent = actions.onOpenRecent ?? (() => {});
  const recentItems = recentProjectItems(state.recentProjects ?? [], onOpenRecent);
  const onSlashRaw = actions.onSlash ?? (() => {});
  const onClickHookRaw = actions.onClickHook ?? (() => {});

  return [
    {
      label: "Hephaestus",
      submenu: [
        { label: "About Hephaestus", click: onAbout },
        { type: "separator" },
        // Electron's own `role: "quit"` supplies both the label and Cmd+Q on macOS — no
        // hand-rolled accelerator or click, per Task 3's own test 2 ("every item with a `role`
        // uses Electron's own role string").
        { label: "Quit Hephaestus", role: "quit" },
      ],
    },
    {
      label: "File",
      submenu: [
        // mac-app-plan.md Task 6: was a permanently-disabled stub (`enabled: false`
        // unconditionally); now wired to `main.js`'s folder picker (mac-app.md §5.4), which opens
        // the chosen project BEFORE closing the current window. Enabled unconditionally — like
        // Approve/View's `data-*` hooks, this is a main-process-only action with no dependency
        // on `state` (it does not need a live session to make sense; if anything it is MOST
        // useful when there is none). Cmd+O since 2026-10-04 (see the ACCELERATORS note above).
        { label: "Open Project…", accelerator: "CmdOrCtrl+O", enabled: true, click: onOpenProject },
        // 2026-10-04: the recents list, shown at last (mac-app.md §3.2, §5.4). The submenu is
        // rebuilt with the rest of the menu; its content is `state.recentProjects`, which
        // `main.js` refreshes after each project opens, not on every poll tick.
        {
          label: "Open Recent",
          submenu: recentItems.length > 0 ? recentItems : [{ label: "No Recent Projects", enabled: false }],
        },
        // mac-app.md §5.4's own name ("Switching projects without quitting"), kept as an alias:
        // the SAME handler as `Open Project…` — two menu entries, one code path for "pick a
        // folder and switch to it" rather than two that could drift apart.
        { label: "Switch Project…", enabled: true, click: onSwitchProject },
      ],
    },
    {
      label: "Edit",
      submenu: [
        // The Edit-menu gap Task 3's own report carried forward: with NO Edit menu at all,
        // macOS's default key-equivalent dispatch has nothing to route Cmd+C/Cmd+V/Cmd+A to
        // (there is no preload/`contextBridge` here — spec §5.2 — so these rely entirely on
        // Chromium's native edit commands, which macOS wires through the FIRST RESPONDER only
        // when the app's menu carries a matching role). All six are Electron's own built-in
        // `role`s — no hand-rolled `click`, matching Task 3's own test 2 precedent ("every item
        // with a `role` uses Electron's own role string").
        { role: "undo" },
        { role: "redo" },
        { type: "separator" },
        { role: "cut" },
        { role: "copy" },
        { role: "paste" },
        { role: "selectAll" },
      ],
    },
    {
      label: "Session",
      submenu: [
        { label: "New Session", accelerator: "CmdOrCtrl+N", enabled: composerReady, click: () => onSlashRaw("/new") },
        {
          label: "Compact",
          accelerator: "CmdOrCtrl+Shift+K",
          enabled: composerReady,
          click: () => onSlashRaw("/compact"),
        },
        { label: "Sessions", enabled: composerReady, click: () => onSlashRaw("/sessions") },
        { label: "Model", enabled: composerReady, click: () => onSlashRaw("/model") },
        { label: "Skills", enabled: composerReady, click: () => onSlashRaw("/skills") },
      ],
    },
    {
      label: "Approve",
      submenu: [
        // Enabled only when `[data-approval]` reads other than `"none"` (i.e. `"open"` —
        // `App.tsx`'s own two-value vocabulary for this attribute).
        //
        // Each item CLICKS its own button (channel 2, `fireClickHook`), by the hook that names the
        // decision (`APPROVAL_DECISION_SELECTORS`) — not a key (2026-10-01, review B; the header's
        // channel-2 paragraph has the account). A click works whichever element has focus, and
        // it bypasses the takeover's key-arming delay, which is correct: a menu choice is
        // deliberate, never a stray keystroke. It also settles the old "Escape-first dance"
        // (`shortcuts.md` §2): nothing here depends on which handler happens to see a key first.
        {
          label: "Allow Once",
          enabled: approvalOpen,
          click: () => onClickHookRaw(APPROVAL_DECISION_SELECTORS.allowOnce),
        },
        {
          label: "Allow Always",
          enabled: approvalOpen,
          click: () => onClickHookRaw(APPROVAL_DECISION_SELECTORS.allowAlways),
        },
        { label: "Deny", enabled: approvalOpen, click: () => onClickHookRaw(APPROVAL_DECISION_SELECTORS.deny) },
      ],
    },
    {
      label: "View",
      submenu: [
        // `[data-bench-toggle]` (`ui/Header.tsx`) always exists in the DOM (the header is
        // rendered unconditionally, unlike the sessions-sheet opener — see this file's own
        // `DROPPED_ITEMS` comment for why `[data-shell-sessions-open]` is NOT wired here), so
        // this item stays enabled regardless of `state`.
        { label: "Toggle Bench", accelerator: "CmdOrCtrl+B", click: () => onClickHookRaw("[data-bench-toggle]") },
        { type: "separator" },
        { label: "Check Local Page…", click: orNoop(actions.onCheckPage) },
        { role: "reload" },
        { type: "separator" },
        { role: "zoomIn" },
        { role: "zoomOut" },
        { role: "resetZoom" },
        { type: "separator" },
        { role: "togglefullscreen" },
      ],
    },
    {
      label: "Help",
      submenu: [
        { label: "Shortcuts", accelerator: "CmdOrCtrl+/", enabled: composerReady, click: () => onSlashRaw("/help") },
        { label: "Status", enabled: composerReady, click: () => onSlashRaw("/status") },
      ],
    },
  ];
}

// ---------------------------------------------------------------------------------------------
// Dropped items — exported as data, per this task's own test-first brief
// ---------------------------------------------------------------------------------------------

/**
 * @typedef {{ label: string, menu: string, reason: string }} DroppedMenuItem
 */

/**
 * Every menu item the coordinator's Draft menus named that has neither an existing slash verb
 * (channel 1) nor an existing `data-*` hook (channel 2) to reach the page with, and is therefore
 * left out of {@link menuTemplate} rather than invented. `shortcuts.md`'s own headline finding
 * (New/Compact/Sessions/Model/Skills/Toggle-Bench/Toggle-Theme have no `web/src/` KEYBOARD
 * binding) is not re-listed here — the amendment above already routes every one of those through
 * channel 1 or 2 instead, which is why none of them appears below. What remains is the one item
 * with NEITHER: no slash verb, and a click target with no `data-*` hook at all.
 *
 * @type {DroppedMenuItem[]}
 */
export const DROPPED_ITEMS = [
  {
    label: "Settings",
    menu: "Hephaestus (App)",
    reason:
      "Settings is a row of the header's ⋯ menu (`ui/Menu.tsx`, `data-menu-item=\"settings\"`), " +
      "which is mounted only while the menu is open — so reaching it means first clicking the ⋯ " +
      "button, and that button carries no `data-*` attribute (`aria-label=\"more\"` only). The " +
      "amendment's click-through channel is scoped to the page's EXISTING `data-*` hooks only " +
      "(mirroring `[data-bench-toggle]`/`[data-shell-sessions-open]`), one click each; this " +
      "control has no such hook, and targeting it by visible text is not a hook this codebase's own " +
      "convention recognizes (every other click-through target above is a `data-*` selector). " +
      "Dropped rather than invented a new hook, which would be a `web/src/` change (Constraint 1).",
  },
];

// ---------------------------------------------------------------------------------------------
// The impure half — takes an already-open `win`/`webContents`, exercised only by real Electron
// (this task's own Playwright/hand-run job, mirroring `navigation.js`'s `wire`). No electron
// import anywhere below either: every function receives `win` as a plain parameter and calls
// methods on it structurally, exactly like `window.js`'s own callers pass a `BrowserWindow`
// around without this module needing to construct one.
// ---------------------------------------------------------------------------------------------

/** Reads `[data-session-status]`/`[data-approval]` off the page — READ-ONLY, mirroring
 * mac-app.md §4.2's `badge.js` poll sketch exactly (the same "read what the renderer already
 * renders for its own Playwright suite" shape, kept local and minimal here per the coordinator's
 * brief rather than sharing `badge.js`, which mac-app-plan.md Task 7 owns and this task does
 * not touch). Never sets anything on the page — the one call in this file with NO side effect. */
const READ_MENU_STATE_SCRIPT = `({
  sessionStatus: document.querySelector('[data-session-status]')?.getAttribute('data-session-status') ?? "none",
  approval: document.querySelector('[data-approval]')?.getAttribute('data-approval') ?? "none",
})`;

/**
 * @param {import("electron").BrowserWindow} win
 * @returns {Promise<MenuState>}
 */
export async function readMenuState(win) {
  return /** @type {Promise<MenuState>} */ (win.webContents.executeJavaScript(READ_MENU_STATE_SCRIPT));
}

/** The composer's own accessible role/name (`textbox` named "message") — `Composer.tsx`'s
 * exact `aria-label`, read verbatim, nothing added. A plain CSS attribute selector is sufficient
 * because a `<textarea>`'s implicit ARIA role IS `textbox`; no role-querying library is needed
 * or imported. */
const FOCUS_COMPOSER_SCRIPT = `(() => {
  const el = document.querySelector('textarea[aria-label="message"]');
  if (el) { el.focus(); return true; }
  return false;
})()`;

/**
 * Channel (1): focuses the composer via its existing accessible role/name, then types `verb` and
 * submits it — `slashSequence(verb)`'s own payloads, sent in order. Resolves `false` (does
 * nothing further) when the composer is not in the DOM at all — the same "no session yet" case
 * `menuTemplate`'s `enabled: composerReady` already keeps the menu item from firing in the
 * normal click path; this is the defensive fallback for a poll that raced a state change between
 * the last tick and the click.
 *
 * @param {import("electron").BrowserWindow} win
 * @param {string} verb
 * @returns {Promise<boolean>}
 */
export async function fireSlash(win, verb) {
  const focused = await win.webContents.executeJavaScript(FOCUS_COMPOSER_SCRIPT);
  if (!focused) {
    return false;
  }
  for (const event of slashSequence(verb)) {
    win.webContents.sendInputEvent(event);
  }
  return true;
}

/**
 * Channel (2): clicks the first element matching `selector` if one exists — the View items'
 * `[data-bench-toggle]` and, since 2026-10-01, the three Approve items' `[data-approval-decision]`
 * buttons. `selector` is always one of this file's own literal `data-*` strings (never page
 * content, never model output) — `menuTemplate`'s own `click` closures are the only caller.
 *
 * @param {import("electron").BrowserWindow} win
 * @param {string} selector
 * @returns {Promise<boolean>}
 */
export async function fireClickHook(win, selector) {
  const script = `(() => {
    const el = document.querySelector(${JSON.stringify(selector)});
    if (el) { el.click(); return true; }
    return false;
  })()`;
  return /** @type {Promise<boolean>} */ (win.webContents.executeJavaScript(script));
}
